CREATE TABLE posts (
    id           BIGINT PRIMARY KEY,
    feed_id      BIGINT UNIQUE,                     -- Id assigned when published; feeds order by it
    author_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind         SMALLINT NOT NULL,
    state        SMALLINT NOT NULL,                 -- 0 processing, 1 published, 2 removed, 3 deleted, 4 failed
    restricted   BOOLEAN NOT NULL DEFAULT false,
    failed_by_server BOOLEAN NOT NULL DEFAULT false, -- failed for a server side cause (timeout, killed, internal, never settled); the 30 posts rule skips it
    caption      TEXT NOT NULL DEFAULT '' CHECK (char_length(caption) <= 2200),
    published_at TIMESTAMPTZ,
    expires_at   TIMESTAMPTZ,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (state <> 1 OR feed_id IS NOT NULL),
    CHECK (state <> 1 OR (kind = 4) = (expires_at IS NOT NULL))
);
CREATE INDEX posts_author ON posts (author_id, feed_id DESC) WHERE state = 1;
CREATE INDEX posts_reels ON posts (feed_id DESC) WHERE state = 1 AND kind = 3 AND NOT restricted;
CREATE INDEX posts_story_expiry ON posts (expires_at) WHERE state = 1 AND kind = 4;
CREATE INDEX posts_processing ON posts (author_id) WHERE state = 0;
-- The 30 posts rule of DESIGN 4.12 counts every post an author created in the last 24 hours,
-- whatever its state, so deleting posts does not make room for more; only a post failed for a
-- server side cause is skipped (maintainers' ruling).
CREATE INDEX posts_author_created ON posts (author_id, created_at);
-- The author's own waiting and failed posts, newest first, shown on their own grid.
CREATE INDEX posts_author_unpublished ON posts (author_id, created_at DESC, id DESC) WHERE state IN (0, 4);
CREATE TABLE post_media (
    post_id  BIGINT NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    position SMALLINT NOT NULL CHECK (position BETWEEN 0 AND 9),
    media_id BIGINT NOT NULL,                       -- no foreign key: media migrates in a parallel track; Media::attach checks it
    PRIMARY KEY (post_id, position)
);
CREATE INDEX post_media_media ON post_media (media_id);
CREATE TABLE post_counters (
    post_id          BIGINT PRIMARY KEY REFERENCES posts(id) ON DELETE CASCADE,
    like_count       BIGINT NOT NULL DEFAULT 0,
    comment_count    BIGINT NOT NULL DEFAULT 0,
    view_count       BIGINT NOT NULL DEFAULT 0,
    completion_count BIGINT NOT NULL DEFAULT 0
);
CREATE TABLE likes (
    post_id    BIGINT NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    user_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (post_id, user_id)
);
CREATE INDEX likes_user ON likes (user_id, created_at DESC);
CREATE TABLE comments (
    id         BIGINT PRIMARY KEY,
    post_id    BIGINT NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    author_id  BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    body       TEXT NOT NULL CHECK (char_length(body) BETWEEN 1 AND 2200),
    state      SMALLINT NOT NULL DEFAULT 1,         -- 1 visible, 2 removed, 3 deleted
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX comments_post ON comments (post_id, id) WHERE state = 1;
CREATE INDEX comments_author ON comments (author_id);
CREATE TABLE not_interested (
    user_id    BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    post_id    BIGINT NOT NULL REFERENCES posts(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, post_id)
);
-- A deleted post's notifications, every recipient's, are deleted with it (DESIGN 4.3.5 note).
CREATE INDEX notifications_post ON notifications (post_id) WHERE post_id IS NOT NULL;
