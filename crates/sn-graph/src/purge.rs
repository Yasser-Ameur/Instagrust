//! Step 4 of the purge of DESIGN 6.2 and the graph part of a user's export: `Graph::purge_user`
//! deletes every graph row of a user, `Graph::export_user` reads them.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use sn_core::{Id, SocialEvent, Timestamp};

use crate::routes::rfc3339;
use crate::{FOLLOWEE_IDS_SQL, Graph, NotificationKind, shown_to_viewer};

/// The user's row, locked first and alone (Revision 28): every follow, request, block and mute
/// of the user takes it shared, so once it is held nothing new reaches the user's graph rows.
const PURGE_LOCK_SQL: &str = "SELECT dense_id FROM users WHERE id = $1 FOR UPDATE";

/// The users whose hidden set holds $1: those it blocks, who block it, who mute it.
const HIDDEN_HOLDERS_SQL: &str = "SELECT blocked_id FROM blocks WHERE blocker_id = $1 \
     UNION SELECT blocker_id FROM blocks WHERE blocked_id = $1 \
     UNION SELECT muter_id FROM mutes WHERE muted_id = $1";

/// The rows of the user in each graph table, locked in primary key order before they are
/// deleted. Two purges of users who follow, block or ask each other share those rows; in key
/// order they lock them one after the other instead of each holding the row the other waits for.
const LOCK_PURGED_SQL: [&str; 4] = [
    "SELECT 1 FROM follow_requests WHERE requester_id = $1 OR target_id = $1 \
     ORDER BY requester_id, target_id FOR UPDATE",
    "SELECT 1 FROM blocks WHERE blocker_id = $1 OR blocked_id = $1 \
     ORDER BY blocker_id, blocked_id FOR UPDATE",
    "SELECT 1 FROM mutes WHERE muter_id = $1 OR muted_id = $1 \
     ORDER BY muter_id, muted_id FOR UPDATE",
    "SELECT 1 FROM follows WHERE follower_id = $1 OR followee_id = $1 \
     ORDER BY follower_id, followee_id FOR UPDATE",
];

const PURGE_REQUESTS_SQL: &str =
    "DELETE FROM follow_requests WHERE requester_id = $1 OR target_id = $1";
const PURGE_BLOCKS_SQL: &str = "DELETE FROM blocks WHERE blocker_id = $1 OR blocked_id = $1";
pub(crate) const PURGE_MUTES_SQL: &str = "DELETE FROM mutes WHERE muter_id = $1 OR muted_id = $1";

/// The user's follows of others, deleted, with each followee's dense id.
const PURGE_FOLLOWING_SQL: &str = "DELETE FROM follows WHERE follower_id = $1 \
     RETURNING followee_id, (SELECT dense_id FROM users WHERE id = followee_id)";

/// The follows of the user by others, deleted.
const PURGE_FOLLOWERS_SQL: &str =
    "DELETE FROM follows WHERE followee_id = $1 RETURNING follower_id";

/// The notifications to and by the user, locked in ascending id order and deleted.
pub(crate) const PURGE_NOTIFICATIONS_SQL: &str = "DELETE FROM notifications WHERE id = ANY(ARRAY( \
     SELECT id FROM notifications WHERE user_id = $1 OR actor_id = $1 ORDER BY id FOR UPDATE))";

/// The counter rows of $1, locked in ascending user id order.
const LOCK_COUNTERS_SQL: &str =
    "SELECT user_id FROM user_counters WHERE user_id = ANY($1) ORDER BY user_id FOR UPDATE";

/// Takes $2 from the follower count and $3 from the following count of each user $1.
const SUBTRACT_COUNTERS_SQL: &str = "UPDATE user_counters c SET \
     follower_count = GREATEST(c.follower_count - d.f, 0), \
     following_count = GREATEST(c.following_count - d.g, 0) \
     FROM unnest($1::bigint[], $2::bigint[], $3::bigint[]) AS d(id, f, g) WHERE c.user_id = d.id";

const PURGE_COUNTER_SQL: &str = "DELETE FROM user_counters WHERE user_id = $1";

/// The pages of the export, each in one snapshot.
/// A user pending deletion is hidden from the others at once (PRD R49), so a list of the people
/// around the exporter leaves them out: they come back after a restore.
const EXPORT_FOLLOWING_SQL: &str = "SELECT f.followee_id, f.created_at FROM follows f \
     JOIN users u ON u.id = f.followee_id AND u.state <> 2 \
     WHERE f.follower_id = $1 ORDER BY f.followee_id";
const EXPORT_FOLLOWERS_SQL: &str = "SELECT f.follower_id, f.created_at FROM follows f \
     JOIN users u ON u.id = f.follower_id AND u.state <> 2 \
     WHERE f.followee_id = $1 ORDER BY f.follower_id";
const EXPORT_SENT_SQL: &str = "SELECT r.target_id, r.created_at FROM follow_requests r \
     JOIN users u ON u.id = r.target_id AND u.state <> 2 \
     WHERE r.requester_id = $1 ORDER BY r.target_id";
const EXPORT_RECEIVED_SQL: &str = "SELECT r.requester_id, r.created_at FROM follow_requests r \
     JOIN users u ON u.id = r.requester_id AND u.state <> 2 \
     WHERE r.target_id = $1 ORDER BY r.requester_id";
const EXPORT_BLOCKS_SQL: &str =
    "SELECT blocked_id, created_at FROM blocks WHERE blocker_id = $1 ORDER BY blocked_id";
const EXPORT_MUTES_SQL: &str =
    "SELECT muted_id, created_at FROM mutes WHERE muter_id = $1 ORDER BY muted_id";

/// The user's notifications the inbox would show, oldest first.
const EXPORT_NOTIFICATIONS_SQL: &str = concat!(
    "SELECT n.id, n.kind, n.actor_id, n.post_id, n.comment_id, n.created_at, n.read \
     FROM notifications n WHERE n.user_id = $1 AND (n.actor_id IS NULL OR EXISTS ( \
       SELECT 1 FROM users u WHERE u.id = n.actor_id AND ",
    shown_to_viewer!("u"),
    ")) ORDER BY n.id"
);

const EXPORT_COUNTS_SQL: &str = "SELECT post_count, follower_count, following_count \
     FROM user_counters WHERE user_id = $1";

/// The followees a purge removed, with their dense ids.
type Followees = Vec<(i64, u32)>;

fn dense_u32(d: Option<i32>) -> u32 {
    d.and_then(|d| u32::try_from(d).ok()).unwrap_or(0)
}

fn closed(e: tokio::task::JoinError) -> sqlx::Error {
    sqlx::Error::Protocol(format!("the purge task ended: {e}"))
}

impl Graph {
    /// Deletes every graph row of the user in one transaction: follows both ways, follow
    /// requests both ways, blocks and mutes either way, the notifications to and by the user,
    /// and the user's counter row; the counters of the users it followed or was followed by
    /// lose that follow. The users row stays for sn-accounts. Running it again changes nothing.
    /// It runs in a task of its own that the caller awaits and publishes `Unfollowed` for each
    /// follow of the user, so the feed drops the followee from the user's timeline.
    ///
    /// The cache guards are taken once the user's row is locked, before the commit: the
    /// followers guard of the user and of each author it follows, and the hidden set guard of
    /// the user and of each user whose set holds it. With the row locked no new follow, block
    /// or mute of the user can begin, so the rows read then are all the purge changes, and a
    /// guard taken at any time before the commit keeps a set read before the commit out of the
    /// cache after it.
    pub async fn purge_user(&self, user_id: Id) -> Result<(), sqlx::Error> {
        let graph = self.clone();
        tokio::spawn(async move { graph.purge_task(user_id).await })
            .await
            .map_err(closed)?
    }

    async fn purge_task(&self, user: Id) -> Result<(), sqlx::Error> {
        let key = user.as_i64();
        let mut tx = self.pool().begin().await?;
        sn_db::purge::lock_purges(&mut tx).await?;
        let own: Option<Option<i32>> = match sqlx::query_scalar(PURGE_LOCK_SQL)
            .bind(key)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(own) => own,
            Err(e) => {
                let _ = tx.rollback().await;
                return Err(e);
            }
        };
        let Some(own) = own else {
            tx.rollback().await?;
            return Ok(());
        };
        let read = async {
            let followees: Vec<i64> = sqlx::query_scalar(FOLLOWEE_IDS_SQL)
                .bind(key)
                .fetch_all(&mut *tx)
                .await?;
            let holders: Vec<i64> = sqlx::query_scalar(HIDDEN_HOLDERS_SQL)
                .bind(key)
                .fetch_all(&mut *tx)
                .await?;
            Ok::<_, sqlx::Error>((followees, holders))
        }
        .await;
        let (followees, holders) = match read {
            Ok(read) => read,
            Err(e) => {
                let _ = tx.rollback().await;
                return Err(e);
            }
        };
        let own_followers = self.write_followers(user);
        let mut followee_guards: BTreeMap<i64, _> = followees
            .iter()
            .map(|&f| (f, self.write_followers(Id::from_i64(f))))
            .collect();
        let mut hidden: Vec<_> = std::iter::once(key)
            .chain(holders)
            .map(|u| self.write_hidden(Id::from_i64(u)))
            .collect();
        self.seam("purge_locked").await;
        let own_dense = dense_u32(own);
        let followees = match self.purge_in(&mut tx, key).await {
            Ok(followees) => {
                if let Err(e) = self.commit(tx).await {
                    drop(own_followers);
                    for (_, w) in followee_guards {
                        w.lost();
                    }
                    for h in &mut hidden {
                        h.lost();
                    }
                    return Err(e);
                }
                for (f, _) in &followees {
                    if let Some(w) = followee_guards.remove(f) {
                        w.committed(own_dense, false);
                    }
                }
                for (_, w) in followee_guards {
                    w.unchanged();
                }
                // The user's own entry goes: dropped with no outcome, the guard removes it.
                drop(own_followers);
                drop(hidden);
                followees
            }
            Err(e) => {
                for (_, w) in followee_guards {
                    w.unchanged();
                }
                own_followers.unchanged();
                let _ = tx.rollback().await;
                return Err(e);
            }
        };
        for (followee, dense) in followees {
            self.bus().publish(SocialEvent::Unfollowed {
                follower_id: user,
                follower_dense: own_dense,
                followee_id: Id::from_i64(followee),
                followee_dense: dense,
            });
        }
        Ok(())
    }

    /// The deletions of a purge after the user's row is locked, notifications before counters
    /// and every set of rows locked in ascending order.
    async fn purge_in(
        &self,
        conn: &mut sqlx::PgConnection,
        key: i64,
    ) -> Result<Followees, sqlx::Error> {
        for sql in LOCK_PURGED_SQL {
            sqlx::query(sql).bind(key).execute(&mut *conn).await?;
        }
        for sql in [PURGE_REQUESTS_SQL, PURGE_BLOCKS_SQL, PURGE_MUTES_SQL] {
            sqlx::query(sql).bind(key).execute(&mut *conn).await?;
        }
        let followees: Vec<(i64, Option<i32>)> = sqlx::query_as(PURGE_FOLLOWING_SQL)
            .bind(key)
            .fetch_all(&mut *conn)
            .await?;
        let followers: Vec<i64> = sqlx::query_scalar(PURGE_FOLLOWERS_SQL)
            .bind(key)
            .fetch_all(&mut *conn)
            .await?;
        sqlx::query(PURGE_NOTIFICATIONS_SQL)
            .bind(key)
            .execute(&mut *conn)
            .await?;
        // Each other user loses one follower per followee row and one followee per follower
        // row; the counter rows are locked in ascending ids before any changes.
        let mut deltas: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
        for (f, _) in &followees {
            deltas.entry(*f).or_default().0 += 1;
        }
        for f in &followers {
            deltas.entry(*f).or_default().1 += 1;
        }
        let mut locked: Vec<i64> = deltas.keys().copied().collect();
        locked.push(key);
        locked.sort_unstable();
        sqlx::query(LOCK_COUNTERS_SQL)
            .bind(&locked)
            .fetch_all(&mut *conn)
            .await?;
        let (ids, (f, g)): (Vec<i64>, (Vec<i64>, Vec<i64>)) = deltas.into_iter().unzip();
        sqlx::query(SUBTRACT_COUNTERS_SQL)
            .bind(&ids)
            .bind(&f)
            .bind(&g)
            .execute(&mut *conn)
            .await?;
        sqlx::query(PURGE_COUNTER_SQL)
            .bind(key)
            .execute(&mut *conn)
            .await?;
        Ok(followees
            .into_iter()
            .map(|(f, d)| (f, dense_u32(d)))
            .collect())
    }

    /// The user's graph rows for the export of DESIGN 6.2, read in one repeatable read
    /// snapshot: the users it follows and who follow it, the requests it sent and received, the
    /// users it blocks and mutes, the notifications its inbox shows and its counters. Nothing
    /// another user decided about the user is in it: no block or mute of the user by others,
    /// and no notification by an actor the inbox hides. An unknown user exports empty lists.
    pub async fn export_user(&self, user_id: Id) -> Result<Value, sqlx::Error> {
        let key = user_id.as_i64();
        let mut tx = self.pool().begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        let mut out = serde_json::Map::new();
        for (name, sql) in [
            ("following", EXPORT_FOLLOWING_SQL),
            ("followers", EXPORT_FOLLOWERS_SQL),
            ("follow_requests_sent", EXPORT_SENT_SQL),
            ("follow_requests_received", EXPORT_RECEIVED_SQL),
            ("blocks", EXPORT_BLOCKS_SQL),
            ("mutes", EXPORT_MUTES_SQL),
        ] {
            let rows: Vec<(i64, Timestamp)> =
                sqlx::query_as(sql).bind(key).fetch_all(&mut *tx).await?;
            let rows: Vec<Value> = rows
                .into_iter()
                .map(|(id, at)| json!({"user_id": id.to_string(), "created_at": rfc3339(at)}))
                .collect();
            out.insert(name.to_owned(), Value::Array(rows));
        }
        type Note = (
            i64,
            i16,
            Option<i64>,
            Option<i64>,
            Option<i64>,
            Timestamp,
            bool,
        );
        let notes: Vec<Note> = sqlx::query_as(EXPORT_NOTIFICATIONS_SQL)
            .bind(key)
            .fetch_all(&mut *tx)
            .await?;
        let notes: Vec<Value> = notes
            .into_iter()
            .map(|(id, kind, actor, post, comment, at, read)| {
                json!({
                    "id": id.to_string(),
                    "kind": NotificationKind::from_i16(kind).map(NotificationKind::as_str),
                    "actor_id": actor.map(|a| a.to_string()),
                    "post_id": post.map(|p| p.to_string()),
                    "comment_id": comment.map(|c| c.to_string()),
                    "created_at": rfc3339(at),
                    "read": read,
                })
            })
            .collect();
        out.insert("notifications".to_owned(), Value::Array(notes));
        let counts: Option<(i64, i64, i64)> = sqlx::query_as(EXPORT_COUNTS_SQL)
            .bind(key)
            .fetch_optional(&mut *tx)
            .await?;
        let (posts, followers, following) = counts.unwrap_or_default();
        out.insert(
            "counts".to_owned(),
            json!({
                "post_count": posts.max(0),
                "follower_count": followers.max(0),
                "following_count": following.max(0),
            }),
        );
        tx.rollback().await?;
        Ok(Value::Object(out))
    }
}
