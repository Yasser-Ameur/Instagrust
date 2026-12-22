//! Blocks, mutes, follow requests, follower removal and the unread count (DESIGN 4.4.3). Every write of `follows` here holds the followers cache guard of each author
//! it may change, and every write of a block or a mute holds the hidden set guard of each user
//! whose set it changes, from before its transaction until after its commit, and runs in a task
//! of its own that the request awaits, as a follow does.

use axum::Router;
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use serde::Serialize;
use sn_accounts::{CurrentUser, UserBrief};
use sn_core::{
    ApiError, EngagementKind, ErrorCode, Id, Json, Page, RateAction, RateLimiter, SocialEvent,
};

use crate::routes::{
    DELETE_REQUEST_SQL, Empty, FOLLOW_CAP_LOCK_SQL, INSERT_FOLLOW_SQL, adjust_follow_counts,
    check_rate, db, finish_write, fold31, lock_users, not_found, page_query, split_page,
};
use crate::{Graph, NewNotification, NotificationKind, shown_to_viewer};

pub(crate) fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Graph: FromRef<S>,
    RateLimiter: FromRef<S>,
{
    Router::new()
        .route("/notifications/unread-count", get(unread_count))
        .route("/me/follow-requests", get(follow_requests))
        .route("/me/follow-requests/{user_id}/approve", post(approve))
        .route("/me/follow-requests/{user_id}", delete(deny))
        .route("/me/blocks", get(blocks))
        .route("/me/blocks/{user_id}", put(block).delete(unblock))
        .route("/me/mutes", get(mutes))
        .route("/me/mutes/{user_id}", put(mute).delete(unmute))
        .route("/me/followers/{user_id}", delete(remove_follower))
}

/// The unread count stops at this many (DESIGN 4.4.3).
const UNREAD_CAP: i64 = 100;

/// Exclusive locks on the rows of users $1, in ascending id order, with their dense ids and
/// states: a block and an unblock take them on both users (Revision 28), so they run one after
/// the other with every follow, request, mute and engagement of the pair.
const LOCK_USERS_UPDATE_SQL: &str =
    "SELECT id, dense_id, state FROM users WHERE id = ANY($1) ORDER BY id FOR UPDATE";

/// The state of user $2 (NULL when missing), whether $1 blocks $2 and whether $2 blocks $1,
/// read before any lock. Every part runs whatever the others find, so a missing target and a
/// target that blocks the caller cost the same three index probes and one statement.
const TARGET_SQL: &str = "SELECT (SELECT state FROM users WHERE id = $2), \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $1 AND blocked_id = $2), \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $2 AND blocked_id = $1)";

/// Whether $1 blocks $2 and whether $2 blocks $1.
const BLOCKS_BETWEEN_SQL: &str = "SELECT \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $1 AND blocked_id = $2), \
     EXISTS (SELECT 1 FROM blocks WHERE blocker_id = $2 AND blocked_id = $1)";

const INSERT_BLOCK_SQL: &str =
    "INSERT INTO blocks (blocker_id, blocked_id) VALUES ($1, $2) ON CONFLICT DO NOTHING";

const DELETE_BLOCK_SQL: &str = "DELETE FROM blocks WHERE blocker_id = $1 AND blocked_id = $2";

/// The follows between $1 and $2, both ways, deleted; answers (follower, followee) of each.
const DELETE_FOLLOWS_BETWEEN_SQL: &str = "DELETE FROM follows \
     WHERE (follower_id = $1 AND followee_id = $2) OR (follower_id = $2 AND followee_id = $1) \
     RETURNING follower_id, followee_id";

const DELETE_REQUESTS_BETWEEN_SQL: &str = "DELETE FROM follow_requests \
     WHERE (requester_id = $1 AND target_id = $2) OR (requester_id = $2 AND target_id = $1)";

/// The notifications of user $1 by actor $2, locked in ascending id order, the order every
/// deleter of notifications takes, then deleted.
const DELETE_NOTIFICATIONS_BY_SQL: &str = "DELETE FROM notifications WHERE id = ANY(ARRAY( \
     SELECT id FROM notifications WHERE user_id = $1 AND actor_id = $2 ORDER BY id FOR UPDATE))";

/// User $2 exists, is active and no block stands between $2 and $1.
const SHOWN_SQL: &str = concat!(
    "SELECT EXISTS (SELECT 1 FROM users u WHERE u.id = $2 AND ",
    shown_to_viewer!("u"),
    ")"
);

const INSERT_MUTE_SQL: &str =
    "INSERT INTO mutes (muter_id, muted_id) VALUES ($1, $2) ON CONFLICT DO NOTHING";

const DELETE_MUTE_SQL: &str = "DELETE FROM mutes WHERE muter_id = $1 AND muted_id = $2";

/// The dense id of requester $2 when it is shown to $1.
const REQUESTER_SQL: &str = concat!(
    "SELECT u.dense_id FROM users u WHERE u.id = $2 AND ",
    shown_to_viewer!("u")
);

/// The unread notifications of user $1 the inbox would show, counted up to the cap.
const UNREAD_SQL: &str = concat!(
    "SELECT count(*) FROM (SELECT 1 FROM notifications n \
     WHERE n.user_id = $1 AND NOT n.read AND (n.actor_id IS NULL OR EXISTS ( \
       SELECT 1 FROM users u WHERE u.id = n.actor_id AND ",
    shown_to_viewer!("u"),
    ")) LIMIT 100) c"
);

/// Requesters of $1 after id $2, in id order, shown to $1. The LIMIT is appended.
const REQUESTS_PAGE_SQL: &str = concat!(
    "SELECT r.requester_id FROM follow_requests r JOIN users u ON u.id = r.requester_id \
     WHERE r.target_id = $1 AND r.requester_id > $2 AND ",
    shown_to_viewer!("u"),
    " ORDER BY r.requester_id LIMIT "
);

/// Users $1 blocks after id $2, in id order, who are active. The LIMIT is appended.
const BLOCKS_PAGE_SQL: &str = "SELECT b.blocked_id FROM blocks b JOIN users u ON u.id = b.blocked_id \
     WHERE b.blocker_id = $1 AND b.blocked_id > $2 AND u.state = 0 \
     ORDER BY b.blocked_id LIMIT ";

/// Users $1 mutes after id $2, in id order, shown to $1. The LIMIT is appended.
const MUTES_PAGE_SQL: &str = concat!(
    "SELECT m.muted_id FROM mutes m JOIN users u ON u.id = m.muted_id \
     WHERE m.muter_id = $1 AND m.muted_id > $2 AND ",
    shown_to_viewer!("u"),
    " ORDER BY m.muted_id LIMIT "
);

/// What a block did.
enum Blocked {
    /// The target is missing, not active, or blocks the caller.
    NotFound,
    /// The block existed already.
    Already,
    /// A new block; the follows it deleted as (follower, followee) and both dense ids.
    New {
        deleted: Vec<(i64, i64)>,
        dense: [(i64, u32); 2],
    },
}

fn dense_u32(d: Option<i32>) -> u32 {
    d.and_then(|d| u32::try_from(d).ok()).unwrap_or(0)
}

fn self_target(what: &str) -> ApiError {
    ApiError::new(
        ErrorCode::ValidationFailed,
        format!("you cannot {what} yourself"),
    )
}

impl Graph {
    /// The statements of a block, in lock order: both users rows `FOR UPDATE` in ascending ids,
    /// the block row, the follows and requests both ways, the blocked user's notifications to
    /// the blocker (ascending ids), then the counter rows (ascending ids).
    async fn block_in(
        &self,
        conn: &mut sqlx::PgConnection,
        me: Id,
        target: Id,
    ) -> Result<Blocked, sqlx::Error> {
        let rows: Vec<(i64, Option<i32>, i16)> = sqlx::query_as(LOCK_USERS_UPDATE_SQL)
            .bind(vec![me.as_i64(), target.as_i64()])
            .fetch_all(&mut *conn)
            .await?;
        self.seam("block_locked").await;
        let Some(&(_, target_dense, target_state)) = rows.iter().find(|r| r.0 == target.as_i64())
        else {
            return Ok(Blocked::NotFound);
        };
        let me_row = rows.iter().find(|r| r.0 == me.as_i64());
        let me_dense = me_row.map_or(0, |r| dense_u32(r.1));
        // The actor's state, read under the lock: a block by a request that passed the session
        // layer before a deletion request committed writes nothing.
        if me_row.is_none_or(|r| r.2 != 0) || target_state != 0 {
            return Ok(Blocked::NotFound);
        }
        let (mine, theirs): (bool, bool) = sqlx::query_as(BLOCKS_BETWEEN_SQL)
            .bind(me.as_i64())
            .bind(target.as_i64())
            .fetch_one(&mut *conn)
            .await?;
        if theirs {
            return Ok(Blocked::NotFound);
        }
        if mine {
            return Ok(Blocked::Already);
        }
        sqlx::query(INSERT_BLOCK_SQL)
            .bind(me.as_i64())
            .bind(target.as_i64())
            .execute(&mut *conn)
            .await?;
        let deleted: Vec<(i64, i64)> = sqlx::query_as(DELETE_FOLLOWS_BETWEEN_SQL)
            .bind(me.as_i64())
            .bind(target.as_i64())
            .fetch_all(&mut *conn)
            .await?;
        sqlx::query(DELETE_REQUESTS_BETWEEN_SQL)
            .bind(me.as_i64())
            .bind(target.as_i64())
            .execute(&mut *conn)
            .await?;
        sqlx::query(DELETE_NOTIFICATIONS_BY_SQL)
            .bind(me.as_i64())
            .bind(target.as_i64())
            .execute(&mut *conn)
            .await?;
        for &(follower, followee) in &deleted {
            adjust_follow_counts(conn, Id::from_i64(follower), Id::from_i64(followee), -1).await?;
        }
        Ok(Blocked::New {
            deleted,
            dense: [
                (me.as_i64(), me_dense),
                (target.as_i64(), dense_u32(target_dense)),
            ],
        })
    }

    /// Whether the caller blocks `target`, whether `target` blocks the caller, and whether
    /// `target` exists and is active, read with `TARGET_SQL`.
    async fn target(&self, me: Id, target: Id) -> Result<(bool, bool, bool), ApiError> {
        let (state, mine, theirs): (Option<i16>, bool, bool) = sqlx::query_as(TARGET_SQL)
            .bind(me.as_i64())
            .bind(target.as_i64())
            .fetch_one(self.pool())
            .await
            .map_err(db("reading a target"))?;
        Ok((mine, theirs, state == Some(0)))
    }

    /// A block, holding the followers guards and the hidden set guards of both users.
    async fn block_task(&self, me: Id, target: Id) -> Result<(), ApiError> {
        // A missing target and one that blocks the caller answer here, through the same
        // statement and before any guard, transaction or lock, so their 404s cannot be told
        // apart by the work behind them. The locked checks below catch a change in between.
        let (_, theirs, active) = self.target(me, target).await?;
        if theirs || !active {
            self.seam("target_refused").await;
            return Err(not_found());
        }
        let followers = [self.write_followers(me), self.write_followers(target)];
        let mut hidden = [self.write_hidden(me), self.write_hidden(target)];
        let mut tx = self.pool().begin().await.map_err(db("starting a block"))?;
        let (deleted, dense) = match self.block_in(&mut tx, me, target).await {
            Ok(Blocked::New { deleted, dense }) => {
                if let Err(e) = self.commit(tx).await {
                    for w in followers {
                        w.lost();
                    }
                    for h in &mut hidden {
                        h.lost();
                    }
                    return Err(sn_db::map_err("committing a block", e));
                }
                let dense_of = |id: i64| dense.iter().find(|d| d.0 == id).map_or(0, |d| d.1);
                for w in followers {
                    // The cached followers of `key` lose the other user when that follow went.
                    let key = w.key();
                    match deleted.iter().find(|d| d.1 == key) {
                        Some(&(follower, _)) => w.committed(dense_of(follower), false),
                        None => w.unchanged(),
                    }
                }
                (deleted, dense)
            }
            outcome => {
                for w in followers {
                    w.unchanged();
                }
                tx.rollback().await.map_err(db("ending a block"))?;
                return match outcome {
                    Ok(Blocked::Already) => Ok(()),
                    Ok(_) => Err(not_found()),
                    Err(e) => Err(sn_db::map_err("blocking a user", e)),
                };
            }
        };
        drop(hidden);
        let dense_of = |id: i64| dense.iter().find(|d| d.0 == id).map_or(0, |d| d.1);
        for (follower, followee) in deleted {
            self.bus().publish(SocialEvent::Unfollowed {
                follower_id: Id::from_i64(follower),
                follower_dense: dense_of(follower),
                followee_id: Id::from_i64(followee),
                followee_dense: dense_of(followee),
            });
        }
        for user in [me, target] {
            self.bus()
                .publish(SocialEvent::HiddenChanged { user_id: user });
        }
        Ok(())
    }

    /// An unblock: both users rows `FOR UPDATE` in ascending ids, then the block row. It writes
    /// no follow, so the followers guards it holds end unchanged.
    async fn unblock_task(&self, me: Id, target: Id) -> Result<(), ApiError> {
        let followers = [self.write_followers(me), self.write_followers(target)];
        let mut hidden = [self.write_hidden(me), self.write_hidden(target)];
        let mut tx = self
            .pool()
            .begin()
            .await
            .map_err(db("starting an unblock"))?;
        let deleted = async {
            sqlx::query(LOCK_USERS_UPDATE_SQL)
                .bind(vec![me.as_i64(), target.as_i64()])
                .fetch_all(&mut *tx)
                .await?;
            sqlx::query(DELETE_BLOCK_SQL)
                .bind(me.as_i64())
                .bind(target.as_i64())
                .execute(&mut *tx)
                .await
                .map(|r| r.rows_affected())
        }
        .await;
        for w in followers {
            w.unchanged();
        }
        match deleted {
            Ok(0) => {
                tx.rollback().await.map_err(db("ending an unblock"))?;
                return Ok(());
            }
            Ok(_) => {
                if let Err(e) = tx.commit().await {
                    for h in &mut hidden {
                        h.lost();
                    }
                    return Err(sn_db::map_err("committing an unblock", e));
                }
            }
            Err(e) => {
                let _ = tx.rollback().await;
                return Err(sn_db::map_err("unblocking a user", e));
            }
        }
        drop(hidden);
        for user in [me, target] {
            self.bus()
                .publish(SocialEvent::HiddenChanged { user_id: user });
        }
        Ok(())
    }

    /// A mute: both users rows shared in ascending ids, then the mute row of a target shown to
    /// the caller; 404 for any other target.
    async fn mute_task(&self, me: Id, target: Id) -> Result<(), ApiError> {
        // A target not shown to the caller answers here, as in a block.
        let (mine, theirs, active) = self.target(me, target).await?;
        if mine || theirs || !active {
            self.seam("target_refused").await;
            return Err(not_found());
        }
        let mut hidden = self.write_hidden(me);
        let mut tx = self.pool().begin().await.map_err(db("starting a mute"))?;
        let outcome = async {
            if !lock_users(&mut tx, me, target).await? {
                return Ok(None);
            }
            let shown: bool = sqlx::query_scalar(SHOWN_SQL)
                .bind(me.as_i64())
                .bind(target.as_i64())
                .fetch_one(&mut *tx)
                .await?;
            if !shown {
                return Ok(None);
            }
            sqlx::query(INSERT_MUTE_SQL)
                .bind(me.as_i64())
                .bind(target.as_i64())
                .execute(&mut *tx)
                .await
                .map(|r| Some(r.rows_affected()))
        }
        .await;
        match outcome {
            Ok(None) => {
                tx.rollback().await.map_err(db("ending a mute"))?;
                Err(not_found())
            }
            Ok(Some(0)) => {
                tx.rollback().await.map_err(db("ending a mute"))?;
                Ok(())
            }
            Ok(Some(_)) => {
                if let Err(e) = tx.commit().await {
                    hidden.lost();
                    return Err(sn_db::map_err("committing a mute", e));
                }
                drop(hidden);
                self.bus()
                    .publish(SocialEvent::HiddenChanged { user_id: me });
                Ok(())
            }
            Err(e) => {
                let _ = tx.rollback().await;
                Err(sn_db::map_err("muting a user", e))
            }
        }
    }

    /// An unmute: one statement, committed on its own.
    /// Unmutes `target`; the feed hears `HiddenLifted` with the caller's dense id, since posts
    /// its timeline was built without may show again.
    async fn unmute_task(&self, me: Id, me_dense: u32, target: Id) -> Result<(), ApiError> {
        let hidden = self.write_hidden(me);
        let deleted = sqlx::query(DELETE_MUTE_SQL)
            .bind(me.as_i64())
            .bind(target.as_i64())
            .execute(self.pool())
            .await
            .map_err(db("unmuting a user"))?
            .rows_affected();
        drop(hidden);
        if deleted > 0 {
            self.bus()
                .publish(SocialEvent::HiddenChanged { user_id: me });
            self.bus().publish(SocialEvent::HiddenLifted {
                user_id: me,
                user_dense: me_dense,
            });
        }
        Ok(())
    }

    /// Approves the request of `requester`, in the lock order of a follow: both users rows
    /// shared in ascending ids, the requester's cap lock, the request row, the follow row, the
    /// notification, then the counters. The approval consumes the request: its delete must
    /// remove the row, or nothing is written and the answer is 404, so a request withdrawn or
    /// denied meanwhile never becomes a follow. The caps need no check: the request counted
    /// toward the requester's followee cap and the follow takes its place in one transaction.
    async fn approve_task(&self, me: &CurrentUser, requester: Id) -> Result<(), ApiError> {
        let write = self.write_followers(me.user_id);
        let mut tx = self
            .pool()
            .begin()
            .await
            .map_err(db("starting an approval"))?;
        let outcome = async {
            if !lock_users(&mut tx, me.user_id, requester).await? {
                return Ok(None);
            }
            let dense: Option<Option<i32>> = sqlx::query_scalar(REQUESTER_SQL)
                .bind(me.user_id.as_i64())
                .bind(requester.as_i64())
                .fetch_optional(&mut *tx)
                .await?;
            let Some(dense) = dense else {
                return Ok(None);
            };
            self.seam("approve_checked").await;
            sqlx::query(FOLLOW_CAP_LOCK_SQL)
                .bind(fold31(requester))
                .execute(&mut *tx)
                .await?;
            let consumed = sqlx::query(DELETE_REQUEST_SQL)
                .bind(requester.as_i64())
                .bind(me.user_id.as_i64())
                .execute(&mut *tx)
                .await?
                .rows_affected();
            if consumed == 0 {
                return Ok(None);
            }
            self.seam("approve_consumed").await;
            let inserted = sqlx::query(INSERT_FOLLOW_SQL)
                .bind(requester.as_i64())
                .bind(me.user_id.as_i64())
                .execute(&mut *tx)
                .await?
                .rows_affected();
            if inserted == 0 {
                return Ok(Some(None));
            }
            self.notify(
                &mut tx,
                NewNotification {
                    user_id: requester,
                    kind: NotificationKind::FollowApproved,
                    actor_id: Some(me.user_id),
                    post_id: None,
                    comment_id: None,
                    statement_id: None,
                    report_id: None,
                },
            )
            .await?;
            adjust_follow_counts(&mut tx, requester, me.user_id, 1).await?;
            Ok(Some(Some(dense_u32(dense))))
        }
        .await;
        let requester_dense = match outcome {
            Ok(None) => {
                write.unchanged();
                tx.rollback().await.map_err(db("ending an approval"))?;
                return Err(not_found());
            }
            Ok(Some(None)) => {
                write.unchanged();
                tx.commit().await.map_err(db("ending an approval"))?;
                return Ok(());
            }
            Ok(Some(Some(dense))) => {
                if let Err(e) = self.commit(tx).await {
                    write.lost();
                    return Err(sn_db::map_err("committing an approval", e));
                }
                write.committed(dense, true);
                dense
            }
            Err(e) => {
                write.unchanged();
                let _ = tx.rollback().await;
                return Err(sn_db::map_err("approving a follow request", e));
            }
        };
        self.bus().publish(SocialEvent::Followed {
            follower_id: requester,
            follower_dense: requester_dense,
            followee_id: me.user_id,
            followee_dense: me.dense_id,
        });
        // The request published nothing; the follow it becomes is logged as a direct one is.
        self.bus().publish(SocialEvent::Engaged {
            viewer_id: requester,
            post_id: None,
            author_id: me.user_id,
            kind: EngagementKind::Follow,
            request_id: None,
        });
        Ok(())
    }

    /// One page of the users `sql` lists for the caller, in id order.
    async fn own_list(
        &self,
        limiter: &RateLimiter,
        user: &CurrentUser,
        query: Option<&str>,
        sql: &str,
    ) -> Result<Page<UserBrief>, ApiError> {
        let (limit, cursor) = page_query(query)?;
        check_rate(self, limiter, RateAction::GraphRead, user)?;
        let rows: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("{sql}{}", limit + 1)))
            .bind(user.user_id.as_i64())
            .bind(cursor.unwrap_or(0))
            .fetch_all(self.pool())
            .await
            .map_err(db("listing users"))?;
        let (rows, next_cursor) = split_page(rows, limit, |id| *id);
        Ok(Page {
            items: self.briefs(&rows).await?,
            next_cursor,
        })
    }
}

/// Runs a write in a task of its own and awaits it, so a dropped request does not cancel a
/// write that began; a panic in it answers 500.
async fn spawned<F>(context: &'static str, write: F) -> Result<(), ApiError>
where
    F: std::future::Future<Output = Result<(), ApiError>> + Send + 'static,
{
    finish_write(context, tokio::spawn(write)).await
}

#[derive(Serialize)]
struct UnreadCount {
    count: i64,
}

/// `GET /notifications/unread-count`: the unread notifications the inbox shows, capped at 100.
async fn unread_count(
    State(graph): State<Graph>,
    user: CurrentUser,
) -> Result<Json<UnreadCount>, ApiError> {
    let count: i64 = sqlx::query_scalar(UNREAD_SQL)
        .bind(user.user_id.as_i64())
        .fetch_one(graph.pool())
        .await
        .map_err(db("counting unread notifications"))?;
    Ok(Json(UnreadCount {
        count: count.min(UNREAD_CAP),
    }))
}

/// `GET /me/follow-requests`: the users waiting for the caller's approval, in id order.
async fn follow_requests(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<Page<UserBrief>>, ApiError> {
    graph
        .own_list(&limiter, &user, query.as_deref(), REQUESTS_PAGE_SQL)
        .await
        .map(Json)
}

/// `POST /me/follow-requests/{user_id}/approve`: 204, or 404 when no request of a user shown to
/// the caller waits.
async fn approve(
    State(graph): State<Graph>,
    user: CurrentUser,
    Path(requester): Path<String>,
    Json(Empty {}): Json<Empty>,
) -> Result<StatusCode, ApiError> {
    let requester: Id = requester.parse().map_err(|_| not_found())?;
    let g = graph.clone();
    spawned("approving a follow request", async move {
        g.approve_task(&user, requester).await
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /me/follow-requests/{user_id}`: 204 whether or not a request waited.
async fn deny(
    State(graph): State<Graph>,
    user: CurrentUser,
    Path(requester): Path<String>,
) -> Result<StatusCode, ApiError> {
    if let Ok(requester) = requester.parse::<Id>() {
        sqlx::query(DELETE_REQUEST_SQL)
            .bind(requester.as_i64())
            .bind(user.user_id.as_i64())
            .execute(graph.pool())
            .await
            .map_err(db("denying a follow request"))?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /me/blocks`: the active users the caller blocks, in id order.
async fn blocks(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<Page<UserBrief>>, ApiError> {
    graph
        .own_list(&limiter, &user, query.as_deref(), BLOCKS_PAGE_SQL)
        .await
        .map(Json)
}

/// `PUT /me/blocks/{user_id}`: 204 for a new or existing block; 404 for a missing, suspended or
/// pending deletion target, or one that blocks the caller, which then learns nothing; 422 for
/// the caller.
/// Spends the `block` rate rule, checked first, so every refusal spends alike.
async fn block(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(target): Path<String>,
    Json(Empty {}): Json<Empty>,
) -> Result<StatusCode, ApiError> {
    check_rate(&graph, &limiter, RateAction::Block, &user)?;
    let target: Id = target.parse().map_err(|_| not_found())?;
    if target == user.user_id {
        return Err(self_target("block"));
    }
    let (g, me) = (graph.clone(), user.user_id);
    spawned(
        "blocking a user",
        async move { g.block_task(me, target).await },
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /me/blocks/{user_id}`: 204 whether or not a block existed.
/// Spends the `block` rate rule, checked first, so every refusal spends alike.
async fn unblock(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(target): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_rate(&graph, &limiter, RateAction::Block, &user)?;
    if let Ok(target) = target.parse::<Id>() {
        let (g, me) = (graph.clone(), user.user_id);
        spawned("unblocking a user", async move {
            g.unblock_task(me, target).await
        })
        .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /me/mutes`: the users the caller mutes and still sees, in id order.
async fn mutes(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    RawQuery(query): RawQuery,
) -> Result<Json<Page<UserBrief>>, ApiError> {
    graph
        .own_list(&limiter, &user, query.as_deref(), MUTES_PAGE_SQL)
        .await
        .map(Json)
}

/// `PUT /me/mutes/{user_id}`: 204, 404 for a target not shown to the caller, 422 for the
/// caller.
/// Spends the `block` rate rule, checked first, so every refusal spends alike.
async fn mute(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(target): Path<String>,
    Json(Empty {}): Json<Empty>,
) -> Result<StatusCode, ApiError> {
    check_rate(&graph, &limiter, RateAction::Block, &user)?;
    let target: Id = target.parse().map_err(|_| not_found())?;
    if target == user.user_id {
        return Err(self_target("mute"));
    }
    let (g, me) = (graph.clone(), user.user_id);
    spawned(
        "muting a user",
        async move { g.mute_task(me, target).await },
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /me/mutes/{user_id}`: 204 whether or not a mute existed.
/// Spends the `block` rate rule, checked first, so every refusal spends alike.
async fn unmute(
    State(graph): State<Graph>,
    State(limiter): State<RateLimiter>,
    user: CurrentUser,
    Path(target): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_rate(&graph, &limiter, RateAction::Block, &user)?;
    if let Ok(target) = target.parse::<Id>() {
        let (g, me, dense) = (graph.clone(), user.user_id, user.dense_id);
        spawned("unmuting a user", async move {
            g.unmute_task(me, dense, target).await
        })
        .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /me/followers/{user_id}`: the follow of that user to the caller goes, as if they had
/// unfollowed; 204 whether or not it existed. A request from that user is left waiting.
async fn remove_follower(
    State(graph): State<Graph>,
    user: CurrentUser,
    Path(follower): Path<String>,
) -> Result<StatusCode, ApiError> {
    if let Ok(follower) = follower.parse::<Id>() {
        let (g, me) = (graph.clone(), user.user_id);
        spawned("removing a follower", async move {
            g.unfollow_in_task(follower, me, false).await
        })
        .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}
