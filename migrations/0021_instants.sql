-- Instants (DESIGN 4.3.12): a photo taken in the app at the moment of sending, which each mutual
-- follower of the author can open once within 24 hours, and which the author keeps in a private
-- archive for `instants.archive_days`. The tables are new, so nothing waits on this migration.
CREATE TABLE instants (
    id         BIGINT PRIMARY KEY,
    -- No foreign key: an instant that a report holds as evidence outlives an erased author.
    author_id  BIGINT NOT NULL,
    media_id   BIGINT NOT NULL,                     -- no foreign key, as post_media: Media::attach checks it
    -- Where the largest rendition of the photo is kept, written when the instant is sent, so the
    -- moderators reach held evidence whatever became of the asset and of its owner.
    photo_key    BYTEA NOT NULL,
    photo_ext    SMALLINT NOT NULL,
    photo_width  INTEGER NOT NULL,
    photo_height INTEGER NOT NULL,
    caption    TEXT NOT NULL DEFAULT '' CHECK (char_length(caption) <= 400),
    -- 1 sent, 2 unsent, 3 removed, 4 expired, 5 deleted by its author. 3 and 5 are absent to everyone
    -- but moderators, and a row in either state is kept only while an evidence hold names its photo.
    state      SMALLINT NOT NULL DEFAULT 1 CHECK (state BETWEEN 1 AND 5),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- The author's archive, newest first.
CREATE INDEX instants_author ON instants (author_id, id DESC);
-- The unopened list of a viewer reads the sent instants of each mutual follower.
CREATE INDEX instants_sent ON instants (author_id, id DESC) WHERE state = 1;
-- `instants.expire` ends the recipients' window; `instants.archive` deletes past the archive time.
CREATE INDEX instants_expiry ON instants (created_at) WHERE state = 1;
CREATE INDEX instants_age ON instants (created_at);
CREATE INDEX instants_media ON instants (media_id);
-- The job that ends a tombstone looks at the removed and deleted rows only.
CREATE INDEX instants_gone ON instants (id) WHERE state IN (3, 5);
-- One row per viewer and instant: the primary key is what makes a second open impossible, whatever
-- the application does.
CREATE TABLE instant_opens (
    instant_id BIGINT NOT NULL REFERENCES instants(id) ON DELETE CASCADE,
    viewer_id  BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    opened_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (instant_id, viewer_id)
);
CREATE INDEX instant_opens_viewer ON instant_opens (viewer_id, opened_at DESC);
-- A reaction belongs to an open: a viewer who has not opened an instant cannot have reacted.
CREATE TABLE instant_reactions (
    instant_id BIGINT NOT NULL,
    viewer_id  BIGINT NOT NULL,
    emoji      SMALLINT NOT NULL CHECK (emoji BETWEEN 1 AND 6),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (instant_id, viewer_id),
    FOREIGN KEY (instant_id, viewer_id) REFERENCES instant_opens (instant_id, viewer_id) ON DELETE CASCADE
);
-- One row per instant sent in the last 24 hours, so the 30 per day rule still counts an instant its
-- author deleted from the archive at once. No content: `instants.expire` removes a row after 24 hours.
CREATE TABLE instant_sends (
    author_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    sent_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX instant_sends_author ON instant_sends (author_id, sent_at);
CREATE INDEX instant_sends_age ON instant_sends (sent_at);
-- The viewers who chose "Hide Instants".
CREATE TABLE instant_settings (
    user_id BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    hidden  BOOLEAN NOT NULL DEFAULT false
);
-- A hold placed for an instant names it, so an instant with the same bytes as a reported one is not
-- held with it. Null for the holds of other content.
ALTER TABLE evidence_holds ADD COLUMN instant_id BIGINT;
CREATE INDEX evidence_holds_instant ON evidence_holds (instant_id) WHERE instant_id IS NOT NULL;
