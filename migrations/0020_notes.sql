-- Notes (DESIGN 4.3.12): a short text status that a user's mutual followers see for 24 hours.
-- `author_id` is the primary key, so an account holds one note at a time; a new note replaces the
-- old one, and the likes of the old one go with it. `id` is what the routes name.
-- The text is bounded in code points here (a cluster can hold ten or more) and in graphemes by the application; it is stored in
-- plain text, like a caption.
CREATE TABLE notes (
    author_id  BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    id         BIGINT NOT NULL UNIQUE,
    body       TEXT NOT NULL CHECK (char_length(body) BETWEEN 1 AND 720),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL DEFAULT now() + interval '24 hours',
    CHECK (expires_at > created_at AND expires_at <= created_at + interval '24 hours')
);
-- `note.expire` lists the notes past their expiry, oldest first.
CREATE INDEX notes_expires_at ON notes (expires_at);

-- A like of a note. The author alone reads who liked it. A liker's erasure and the note's
-- deletion each cascade.
CREATE TABLE note_likes (
    note_id    BIGINT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
    liker_id   BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (note_id, liker_id)
);
-- The purge and the export of a liker find their likes through this index, not a scan.
CREATE INDEX note_likes_liker ON note_likes (liker_id);

-- The "Hide notes" setting: the viewer's tray is not shown when it is true.
ALTER TABLE users ADD COLUMN hide_notes BOOLEAN NOT NULL DEFAULT false;

-- What a report of a note keeps of its text, so a moderator can read what was reported after the
-- note expired or was replaced. Null for every other kind of report; removed with the report.
ALTER TABLE reports ADD COLUMN target_text TEXT CHECK (char_length(target_text) <= 720);
