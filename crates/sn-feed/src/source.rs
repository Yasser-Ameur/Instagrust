//! The reads the feed builds on, behind one port so the in-memory core can be tested without a
//! database: `Live` serves them from sn-graph and sn-social, the unit tests from a fake.
//!
//! Three reads the feed needs have no method in the crates this one consumes: the user's
//! stored feed mode defaults (`users.feed_mode_default`, `users.reels_mode_default`), which
//! sn-accounts does not expose; `Social::story_authors`, which sn-social does not have yet; and
//! the check at serve time that a post is still published, neither it nor its author restricted
//! (`users.restricted`, which no read of sn-social or sn-graph applies) and, on home, its author
//! still followed. They are the port `FeedStore`, served by `PgFeedStore` until those crates
//! offer them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use roaring::{RoaringBitmap, RoaringTreemap};
use sn_accounts::CurrentUser;
use sn_core::{ApiError, BoxFut, FeedMode, Id, PostKind};
use sn_social::{Counts, PostMeta, PostView};

/// The kinds a home feed shows: stories go to the tray only.
pub const HOME_KINDS: &[PostKind] = &[PostKind::Photo, PostKind::Video, PostKind::Reel];

type Db<'a, T> = BoxFut<'a, Result<T, sqlx::Error>>;

#[doc(hidden)]
pub trait Source: Send + Sync + 'static {
    fn followee_ids(&self, viewer: Id) -> Db<'_, Vec<Id>>;
    fn follower_counts<'a>(&'a self, authors: &'a [Id]) -> Db<'a, HashMap<Id, u64>>;
    fn followers_dense(&self, author: Id) -> Db<'_, Arc<RoaringBitmap>>;
    fn followee_posts(&self, viewer: Id, before: Option<Id>, limit: i64) -> Db<'_, Vec<PostMeta>>;
    /// The author's published posts of the home kinds below `before`, newest first.
    fn author_posts(&self, author: Id, before: Option<Id>, limit: i64) -> Db<'_, Vec<PostMeta>>;
    fn hidden_set(&self, viewer: Id) -> Db<'_, Arc<RoaringTreemap>>;
    fn not_interested(&self, viewer: Id) -> Db<'_, Arc<RoaringTreemap>>;
    fn visible_authors<'a>(&'a self, viewer: Id, authors: &'a [Id]) -> Db<'a, HashSet<Id>>;
    fn post_meta<'a>(&'a self, ids: &'a [Id]) -> Db<'a, Vec<PostMeta>>;
    fn load_counts<'a>(&'a self, ids: &'a [Id]) -> Db<'a, HashMap<Id, Counts>>;
    fn recent_public_reels(&self, since: Id, limit: i64) -> Db<'_, Vec<PostMeta>>;
    fn hydrate<'a>(
        &'a self,
        viewer: &'a CurrentUser,
        ids: &'a [Id],
    ) -> BoxFut<'a, Result<Vec<PostView>, ApiError>>;
}

/// The production source: sn-graph and sn-social.
pub struct Live {
    pub graph: sn_graph::Graph,
    pub social: sn_social::Social,
}

impl Source for Live {
    fn followee_ids(&self, viewer: Id) -> Db<'_, Vec<Id>> {
        Box::pin(self.graph.followee_ids(viewer))
    }
    fn follower_counts<'a>(&'a self, authors: &'a [Id]) -> Db<'a, HashMap<Id, u64>> {
        Box::pin(self.graph.follower_counts(authors))
    }
    fn followers_dense(&self, author: Id) -> Db<'_, Arc<RoaringBitmap>> {
        Box::pin(self.graph.followers_dense(author))
    }
    fn followee_posts(&self, viewer: Id, before: Option<Id>, limit: i64) -> Db<'_, Vec<PostMeta>> {
        Box::pin(self.social.followee_posts(viewer, before, limit))
    }
    fn author_posts(&self, author: Id, before: Option<Id>, limit: i64) -> Db<'_, Vec<PostMeta>> {
        Box::pin(self.social.author_posts(author, HOME_KINDS, before, limit))
    }
    fn hidden_set(&self, viewer: Id) -> Db<'_, Arc<RoaringTreemap>> {
        Box::pin(self.graph.hidden_set(viewer))
    }
    fn not_interested(&self, viewer: Id) -> Db<'_, Arc<RoaringTreemap>> {
        Box::pin(self.social.not_interested(viewer))
    }
    fn visible_authors<'a>(&'a self, viewer: Id, authors: &'a [Id]) -> Db<'a, HashSet<Id>> {
        Box::pin(self.graph.visible_authors(Some(viewer), authors))
    }
    fn post_meta<'a>(&'a self, ids: &'a [Id]) -> Db<'a, Vec<PostMeta>> {
        Box::pin(self.social.post_meta(ids))
    }
    fn load_counts<'a>(&'a self, ids: &'a [Id]) -> Db<'a, HashMap<Id, Counts>> {
        Box::pin(self.social.load_counts(ids))
    }
    fn recent_public_reels(&self, since: Id, limit: i64) -> Db<'_, Vec<PostMeta>> {
        Box::pin(self.social.recent_public_reels(since, limit))
    }
    fn hydrate<'a>(
        &'a self,
        viewer: &'a CurrentUser,
        ids: &'a [Id],
    ) -> BoxFut<'a, Result<Vec<PostView>, ApiError>> {
        Box::pin(self.social.hydrate(Some(viewer), ids))
    }
}

/// The reads of DESIGN 4.2.10 that the consumed crates do not offer yet.
pub trait FeedStore: Send + Sync + 'static {
    /// The user's stored defaults for home and reels; None when the user has no row.
    fn mode_defaults(&self, user_id: Id) -> Db<'_, Option<(FeedMode, FeedMode)>>;
    /// Followees with at least one published, unexpired, unrestricted story: (author, newest
    /// story feed id, count), the shape of DESIGN 4.2.8 `Social::story_authors`.
    fn story_authors<'a>(&'a self, followees: &'a [Id]) -> Db<'a, Vec<(Id, Id, i64)>>;
    /// Of `ids`, the posts that may be served now: published, not restricted, by an author who
    /// is not restricted, and with `followed_by`, by an author that user follows.
    fn servable<'a>(&'a self, ids: &'a [Id], followed_by: Option<Id>) -> Db<'a, HashSet<Id>>;
}

/// `FeedStore` over the application role's pool.
pub struct PgFeedStore {
    pool: sqlx::PgPool,
}

impl PgFeedStore {
    pub fn new(pool: sqlx::PgPool) -> PgFeedStore {
        PgFeedStore { pool }
    }
}

const MODE_DEFAULTS_SQL: &str =
    "SELECT feed_mode_default, reels_mode_default FROM users WHERE id = $1";

/// Through `posts_author` (author, feed id) for published posts, one probe per followee.
const STORY_AUTHORS_SQL: &str = "SELECT p.author_id, max(p.feed_id), count(*) FROM posts p \
     JOIN users u ON u.id = p.author_id \
     WHERE p.author_id = ANY($1) AND p.state = 1 AND p.kind = 4 AND NOT p.restricted \
       AND NOT u.restricted AND p.expires_at > now() \
     GROUP BY p.author_id";

/// By primary key on `posts` and `users`, and `follows` by its key when $2 is set.
const SERVABLE_SQL: &str = "SELECT p.id FROM posts p JOIN users u ON u.id = p.author_id \
     WHERE p.id = ANY($1) AND p.state = 1 AND NOT p.restricted AND NOT u.restricted \
       AND ($2::bigint IS NULL OR EXISTS (SELECT 1 FROM follows f \
             WHERE f.follower_id = $2 AND f.followee_id = p.author_id))";

impl FeedStore for PgFeedStore {
    fn mode_defaults(&self, user_id: Id) -> Db<'_, Option<(FeedMode, FeedMode)>> {
        Box::pin(async move {
            let row: Option<(i16, i16)> = sqlx::query_as(MODE_DEFAULTS_SQL)
                .bind(user_id.as_i64())
                .fetch_optional(&self.pool)
                .await?;
            Ok(row.and_then(|(home, reels)| {
                Some((FeedMode::from_i16(home)?, FeedMode::from_i16(reels)?))
            }))
        })
    }

    fn story_authors<'a>(&'a self, followees: &'a [Id]) -> Db<'a, Vec<(Id, Id, i64)>> {
        Box::pin(async move {
            if followees.is_empty() {
                return Ok(Vec::new());
            }
            let ids: Vec<i64> = followees.iter().map(|f| f.as_i64()).collect();
            let rows: Vec<(i64, Option<i64>, i64)> = sqlx::query_as(STORY_AUTHORS_SQL)
                .bind(ids)
                .fetch_all(&self.pool)
                .await?;
            Ok(rows
                .into_iter()
                .filter_map(|(a, f, n)| Some((Id::from_i64(a), Id::from_i64(f?), n)))
                .collect())
        })
    }

    fn servable<'a>(&'a self, ids: &'a [Id], followed_by: Option<Id>) -> Db<'a, HashSet<Id>> {
        Box::pin(async move {
            if ids.is_empty() {
                return Ok(HashSet::new());
            }
            let raw: Vec<i64> = ids.iter().map(|i| i.as_i64()).collect();
            let rows: Vec<i64> = sqlx::query_scalar(SERVABLE_SQL)
                .bind(raw)
                .bind(followed_by.map(Id::as_i64))
                .fetch_all(&self.pool)
                .await?;
            Ok(rows.into_iter().map(Id::from_i64).collect())
        })
    }
}
