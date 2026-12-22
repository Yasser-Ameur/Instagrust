//! The reads other crates build on: hydration, post metadata, the not interested set
//! and the post lists of the feeds and profiles.

use std::collections::HashMap;
use std::sync::Arc;

use roaring::RoaringTreemap;
use sn_accounts::{CurrentUser, UserBrief};
use sn_core::{ApiError, Id, MediaView, PostKind, Timestamp};

use crate::{Counts, PostCounts, PostMeta, PostView, Social};

/// The rows one statement of the home pull reads in feed order before it falls back to one
/// probe per followee: four times the page, at least 256 and at most 2,000 (design choices).
const WINDOW_MIN: i64 = 256;
const WINDOW_MAX: i64 = 2_000;
/// The most posts one list call returns.
const LIST_MAX: i64 = 1_000;
/// The most waiting and failed posts an author may hold (maintainers' ruling): `POST /posts` refuses a
/// new post beyond it, so the author's own first profile page, which carries them all, never
/// hides one. A failed post stays until its author deletes it.
pub(crate) const UNPUBLISHED_MAX: i64 = 50;

/// The author's own waiting and failed posts, newest first, through `posts_author_unpublished`.
const OWN_UNPUBLISHED_SQL: &str = "SELECT id FROM posts WHERE author_id = $1 AND state IN (0, 4) \
     ORDER BY created_at DESC, id DESC LIMIT $2";
/// The statements of one home page read one snapshot.
const SNAPSHOT_SQL: &str = "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY";

/// The author of post `p`, `u`, is someone whose posts viewer $1 may see in a feed: active, no
/// block between them in either direction, not muted by the viewer, and the post not marked not
/// interested by the viewer.
macro_rules! feed_author_ok {
    ($p:literal, $author:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM users u WHERE u.id = ",
            $author,
            " AND u.state = 0 AND NOT u.restricted) \
             AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = $1 AND b.blocked_id = ",
            $author,
            ") AND NOT EXISTS (SELECT 1 FROM blocks b WHERE b.blocker_id = ",
            $author,
            " AND b.blocked_id = $1) \
             AND NOT EXISTS (SELECT 1 FROM mutes m WHERE m.muter_id = $1 AND m.muted_id = ",
            $author,
            ") AND NOT EXISTS (SELECT 1 FROM not_interested ni WHERE ni.user_id = $1 \
             AND ni.post_id = ",
            $p,
            ".id)"
        )
    };
}

/// Posts $2 that viewer $1 (NULL when signed out) may see, with their authors: the author sees
/// every state but deleted; anyone else sees a published post of an active author who is public
/// or followed by the viewer, with no block between them (THREAT-MODEL section 6). A published
/// story is seen by no one once it expires, its author included. A post the rule hides is never
/// loaded.
pub(crate) const HYDRATE_SQL: &str = "SELECT p.id, p.author_id, p.kind, p.state, p.caption, \
       p.created_at, p.published_at, p.expires_at, u.username, u.display_name, u.avatar::text, \
       u.is_private, EXISTS (SELECT 1 FROM likes l WHERE l.post_id = p.id AND l.user_id = $1) \
     FROM posts p JOIN users u ON u.id = p.author_id \
     WHERE p.id = ANY($2) AND p.state <> 3 \
       AND (p.kind <> 4 OR p.state <> 1 OR p.expires_at > now()) AND (p.author_id = $1 OR ( \
       p.state = 1 AND u.state = 0 \
       AND (NOT u.is_private OR EXISTS (SELECT 1 FROM follows vf WHERE vf.follower_id = $1 \
         AND vf.followee_id = u.id)) \
       AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = $1 AND vb.blocked_id = u.id) \
       AND NOT EXISTS (SELECT 1 FROM blocks vb WHERE vb.blocker_id = u.id AND vb.blocked_id = $1)))";

const POST_MEDIA_SQL: &str = "SELECT post_id, media_id FROM post_media WHERE post_id = ANY($1) \
     ORDER BY post_id, position";

/// A published story that has not expired yet, or a post of another kind, of posts alias `p`.
macro_rules! live_story {
    ($p:literal) => {
        concat!("(", $p, ".kind <> 4 OR ", $p, ".expires_at > now())")
    };
}

/// The published posts among $1. A post counts as restricted when it is or its author is
/// (DESIGN 4.4.3: restricting a user restricts all their posts); an expired story is left out.
const POST_META_SQL: &str = concat!(
    "SELECT p.id, p.feed_id, p.author_id, p.kind, p.restricted OR u.restricted, \
       char_length(p.caption) \
     FROM posts p JOIN users u ON u.id = p.author_id WHERE p.id = ANY($1) AND p.state = 1 AND ",
    live_story!("p")
);

const NOT_INTERESTED_SQL: &str = "SELECT post_id FROM not_interested WHERE user_id = $1";

/// The home pull, first statement: the newest `window` posts below feed id $2 in feed order
/// (through the unique index on `feed_id`), and of them the published, non-story, unrestricted
/// posts of viewer $1's followees that `feed_author_ok` allows. Its cost is the window, whatever
/// the number of followees or the depth of the cursor. The window and the LIMIT are appended as
/// integer literals.
pub(crate) fn followee_window_sql(window: i64, limit: i64) -> String {
    format!(
        "SELECT w.id, w.feed_id, w.author_id, w.kind, w.restricted, char_length(w.caption) \
         FROM (SELECT id, feed_id, author_id, kind, state, restricted, caption FROM posts \
           WHERE feed_id < $2 ORDER BY feed_id DESC LIMIT {window}) w \
         WHERE w.state = 1 AND w.kind <> 4 AND NOT w.restricted \
           AND EXISTS (SELECT 1 FROM follows f WHERE f.follower_id = $1 \
             AND f.followee_id = w.author_id) AND {} \
         ORDER BY w.feed_id DESC LIMIT {limit}",
        feed_author_ok!("w", "w.author_id")
    )
}

/// The feed id the window of `followee_window_sql` ends at: the `window`th post below $1 in feed
/// order, none when fewer exist. Read from the index alone.
pub(crate) fn window_end_sql(window: i64) -> String {
    format!(
        "SELECT feed_id FROM posts WHERE feed_id < $1 ORDER BY feed_id DESC \
         OFFSET {} LIMIT 1",
        window - 1
    )
}

/// The home pull, second statement, for followees whose posts are too sparse for the window:
/// each followee's newest posts below feed id $2 through `posts_author`, at most `limit` each,
/// merged newest first. One index probe per followee. A post the viewer marked not interested
/// is left out inside the probe, before its per followee limit: left out after it, it took one
/// of the followee's places and hid the followee's next post from the page.
pub(crate) fn followee_probe_sql(limit: i64) -> String {
    format!(
        "SELECT p.id, p.feed_id, p.author_id, p.kind, p.restricted, char_length(p.caption) \
         FROM follows f CROSS JOIN LATERAL ( \
           SELECT q.id, q.feed_id, q.author_id, q.kind, q.restricted, q.caption FROM posts q \
           WHERE q.author_id = f.followee_id AND q.state = 1 AND q.feed_id < $2 \
             AND q.kind <> 4 AND NOT q.restricted AND NOT EXISTS (SELECT 1 FROM not_interested ni \
               WHERE ni.user_id = $1 AND ni.post_id = q.id) \
           ORDER BY q.feed_id DESC LIMIT {limit}) p \
         WHERE f.follower_id = $1 AND {} \
         ORDER BY p.feed_id DESC LIMIT {limit}",
        feed_author_ok!("p", "f.followee_id")
    )
}

/// Published posts of author $1 of kinds $2 below feed id $3, newest first, through
/// `posts_author`, restricted when the post or its author is; an expired story is left out.
/// The LIMIT is appended as an integer literal.
pub(crate) fn author_posts_sql(limit: i64) -> String {
    format!(
        "SELECT p.id, p.feed_id, p.author_id, p.kind, p.restricted OR u.restricted, \
           char_length(p.caption) \
         FROM posts p JOIN users u ON u.id = p.author_id WHERE p.author_id = $1 AND p.state = 1 \
         AND p.kind = ANY($2) AND p.feed_id < $3 AND {} ORDER BY p.feed_id DESC LIMIT {limit}",
        live_story!("p")
    )
}

/// Published, unrestricted reels of active, public, unrestricted authors with feed id $1 or
/// later, newest first, through `posts_reels`.
pub(crate) fn recent_reels_sql(limit: i64) -> String {
    format!(
        "SELECT p.id, p.feed_id, p.author_id, p.kind, p.restricted, char_length(p.caption) \
         FROM posts p JOIN users u ON u.id = p.author_id \
         WHERE p.state = 1 AND p.kind = 3 AND NOT p.restricted AND p.feed_id >= $1 \
           AND u.state = 0 AND NOT u.is_private AND NOT u.restricted \
         ORDER BY p.feed_id DESC LIMIT {limit}"
    )
}

type MetaRow = (i64, Option<i64>, i64, i16, bool, Option<i32>);

fn to_meta(row: MetaRow) -> Option<PostMeta> {
    let (id, feed_id, author_id, kind, restricted, chars) = row;
    let kind = PostKind::from_i16(kind)?;
    Some(PostMeta {
        post_id: Id::from_i64(id),
        feed_id: Id::from_i64(feed_id?),
        author_id: Id::from_i64(author_id),
        kind,
        restricted,
        is_video: matches!(kind, PostKind::Video | PostKind::Reel),
        caption_chars: chars.unwrap_or(0),
    })
}

fn to_ids(ids: &[Id]) -> Vec<i64> {
    ids.iter().map(|id| id.as_i64()).collect()
}

pub(crate) fn rfc3339(t: Timestamp) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

pub(crate) fn kind_name(kind: i16) -> &'static str {
    match PostKind::from_i16(kind) {
        Some(PostKind::Photo) => "photo",
        Some(PostKind::Video) => "video",
        Some(PostKind::Reel) => "reel",
        Some(PostKind::Story) => "story",
        None => "photo",
    }
}

/// The API name of a stored post state (DESIGN 4.3.6); a deleted post is never shown.
pub(crate) fn state_name(state: i16) -> &'static str {
    match state {
        1 => "published",
        2 => "removed",
        4 => "failed",
        _ => "processing",
    }
}

pub(crate) fn parse_avatar(text: Option<&str>) -> Option<sn_core::ImageRef> {
    text.and_then(|t| serde_json::from_str(t).ok())
}

/// A row of `HYDRATE_SQL`.
pub(crate) type HydrateRow = (
    i64,
    i64,
    i16,
    i16,
    String,
    Timestamp,
    Option<Timestamp>,
    Option<Timestamp>,
    String,
    String,
    Option<String>,
    bool,
    bool,
);

/// The view of a loaded post, its media in position order.
pub(crate) fn post_view(row: HydrateRow, media: Vec<MediaView>, counts: Counts) -> PostView {
    let (
        id,
        author_id,
        kind,
        state,
        caption,
        created_at,
        published_at,
        expires_at,
        username,
        display_name,
        avatar,
        is_private,
        liked,
    ) = row;
    PostView {
        id: Id::from_i64(id),
        author: UserBrief {
            id: Id::from_i64(author_id),
            username,
            display_name,
            avatar: parse_avatar(avatar.as_deref()),
            is_private,
        },
        kind: kind_name(kind).to_owned(),
        state: state_name(state).to_owned(),
        caption,
        media,
        created_at: rfc3339(created_at),
        published_at: published_at.map(rfc3339),
        expires_at: expires_at.map(rfc3339),
        counts: PostCounts {
            likes: counts.likes,
            comments: counts.comments,
        },
        liked,
    }
}

impl Social {
    /// Visible posts only, order preserved, invisible ids dropped.
    pub async fn hydrate(
        &self,
        viewer: Option<&CurrentUser>,
        ids: &[Id],
    ) -> Result<Vec<PostView>, ApiError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let raw = to_ids(ids);
        let rows: Vec<HydrateRow> = sqlx::query_as(HYDRATE_SQL)
            .bind(viewer.map(|v| v.user_id.as_i64()))
            .bind(&raw)
            .fetch_all(&self.inner.pool)
            .await
            .map_err(|e| sn_db::map_err("loading posts", e))?;
        self.views_of(raw, rows).await
    }

    /// The views of the loaded `rows`, with their media and counters, in the order of `raw`.
    pub(crate) async fn views_of(
        &self,
        raw: Vec<i64>,
        rows: Vec<HydrateRow>,
    ) -> Result<Vec<PostView>, ApiError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let found: Vec<i64> = rows.iter().map(|r| r.0).collect();
        let pairs: Vec<(i64, i64)> = sqlx::query_as(POST_MEDIA_SQL)
            .bind(&found)
            .fetch_all(&self.inner.pool)
            .await
            .map_err(|e| sn_db::map_err("loading post media", e))?;
        let media_ids: Vec<Id> = pairs.iter().map(|(_, m)| Id::from_i64(*m)).collect();
        let views: HashMap<i64, MediaView> = self
            .inner
            .media
            .views(&media_ids)
            .await?
            .into_iter()
            .map(|v| (v.id.as_i64(), v))
            .collect();
        let found_ids: Vec<Id> = found.iter().copied().map(Id::from_i64).collect();
        let counts = self
            .load_counts(&found_ids)
            .await
            .map_err(|e| sn_db::map_err("loading post counters", e))?;
        let mut by_id: HashMap<i64, HydrateRow> = rows.into_iter().map(|r| (r.0, r)).collect();
        let mut out = Vec::with_capacity(by_id.len());
        for id in raw {
            let Some(row) = by_id.remove(&id) else {
                continue;
            };
            let media = pairs
                .iter()
                .filter(|(p, _)| *p == id)
                .filter_map(|(_, m)| views.get(m).cloned())
                .collect();
            let c = counts.get(&Id::from_i64(id)).copied().unwrap_or_default();
            out.push(post_view(row, media, c));
        }
        Ok(out)
    }

    /// Published posts among `ids`, in the order asked.
    pub async fn post_meta(&self, ids: &[Id]) -> Result<Vec<PostMeta>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let raw = to_ids(ids);
        let rows: Vec<MetaRow> = sqlx::query_as(POST_META_SQL)
            .bind(&raw)
            .fetch_all(&self.inner.pool)
            .await?;
        let mut by_id: HashMap<i64, PostMeta> = rows
            .into_iter()
            .filter_map(to_meta)
            .map(|m| (m.post_id.as_i64(), m))
            .collect();
        Ok(raw.into_iter().filter_map(|id| by_id.remove(&id)).collect())
    }

    /// The posts the viewer marked not interested.
    pub async fn not_interested(&self, viewer: Id) -> Result<Arc<RoaringTreemap>, sqlx::Error> {
        let rows: Vec<i64> = sqlx::query_scalar(NOT_INTERESTED_SQL)
            .bind(viewer.as_i64())
            .fetch_all(&self.inner.pool)
            .await?;
        Ok(Arc::new(
            rows.into_iter()
                .filter_map(|id| u64::try_from(id).ok())
                .collect(),
        ))
    }

    /// The SQL pull path: newest published non-story, non-restricted posts of the viewer's
    /// followees with feed_id < before. Authors in a block with the viewer, muted by the viewer
    /// or not active, and posts the viewer marked not interested, are left out, since no feed
    /// shows them.
    ///
    /// A first statement reads a window of the newest posts below the cursor in feed order and
    /// keeps the followees' posts; it costs the window, whatever the number of followees or the
    /// depth. When the window holds too few, a second statement continues below the window's end
    /// with one index probe per followee. The statements run in one read only REPEATABLE READ
    /// transaction, so a publish between them cannot move the window's end under the page.
    pub async fn followee_posts(
        &self,
        viewer: Id,
        before: Option<Id>,
        limit: i64,
    ) -> Result<Vec<PostMeta>, sqlx::Error> {
        let limit = limit.clamp(0, LIST_MAX);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let before = before.map_or(i64::MAX, Id::as_i64);
        let window = (limit * 4).clamp(WINDOW_MIN, WINDOW_MAX);
        let mut tx = self.inner.pool.begin().await?;
        sqlx::query(SNAPSHOT_SQL).execute(&mut *tx).await?;
        let rows: Vec<MetaRow> =
            sqlx::query_as(sqlx::AssertSqlSafe(followee_window_sql(window, limit)))
                .bind(viewer.as_i64())
                .bind(before)
                .fetch_all(&mut *tx)
                .await?;
        let mut metas: Vec<PostMeta> = rows.into_iter().filter_map(to_meta).collect();
        let missing = limit - i64::try_from(metas.len()).unwrap_or(limit);
        if missing > 0 {
            self.seam("home_window").await;
            let end: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(window_end_sql(window)))
                .bind(before)
                .fetch_optional(&mut *tx)
                .await?;
            // No end means the window reached the oldest post: there is nothing below it.
            if let Some(end) = end {
                let rows: Vec<MetaRow> =
                    sqlx::query_as(sqlx::AssertSqlSafe(followee_probe_sql(missing)))
                        .bind(viewer.as_i64())
                        .bind(end)
                        .fetch_all(&mut *tx)
                        .await?;
                metas.extend(rows.into_iter().filter_map(to_meta));
            }
        }
        tx.commit().await?;
        Ok(metas)
    }

    /// The author's own waiting and failed posts, newest first, at most `UNPUBLISHED_MAX`,
    /// hydrated for the author.
    pub(crate) async fn own_unpublished(
        &self,
        author: &CurrentUser,
    ) -> Result<Vec<PostView>, ApiError> {
        let ids: Vec<i64> = sqlx::query_scalar(OWN_UNPUBLISHED_SQL)
            .bind(author.user_id.as_i64())
            .bind(UNPUBLISHED_MAX)
            .fetch_all(&self.inner.pool)
            .await
            .map_err(|e| sn_db::map_err("loading the author's waiting posts", e))?;
        let ids: Vec<Id> = ids.into_iter().map(Id::from_i64).collect();
        self.hydrate(Some(author), &ids).await
    }

    /// Published posts of the author of the given kinds with feed_id < before, newest first.
    /// The caller checks that the viewer may see the author's posts.
    pub async fn author_posts(
        &self,
        author: Id,
        kinds: &[PostKind],
        before: Option<Id>,
        limit: i64,
    ) -> Result<Vec<PostMeta>, sqlx::Error> {
        let limit = limit.clamp(0, LIST_MAX);
        if limit == 0 || kinds.is_empty() {
            return Ok(Vec::new());
        }
        let kinds: Vec<i16> = kinds.iter().map(|k| *k as i16).collect();
        let rows: Vec<MetaRow> = sqlx::query_as(sqlx::AssertSqlSafe(author_posts_sql(limit)))
            .bind(author.as_i64())
            .bind(kinds)
            .bind(before.map_or(i64::MAX, Id::as_i64))
            .fetch_all(&self.inner.pool)
            .await?;
        Ok(rows.into_iter().filter_map(to_meta).collect())
    }

    /// Public, published, non-restricted reels with feed_id >= since.
    pub async fn recent_public_reels(
        &self,
        since: Id,
        limit: i64,
    ) -> Result<Vec<PostMeta>, sqlx::Error> {
        let limit = limit.clamp(0, LIST_MAX);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let rows: Vec<MetaRow> = sqlx::query_as(sqlx::AssertSqlSafe(recent_reels_sql(limit)))
            .bind(since.as_i64())
            .fetch_all(&self.inner.pool)
            .await?;
        Ok(rows.into_iter().filter_map(to_meta).collect())
    }
}
