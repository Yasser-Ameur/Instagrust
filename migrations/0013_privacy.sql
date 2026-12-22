-- Data export and deletion (DESIGN 4.3.11, DECISIONS Revision 60).
--
-- exports: one row per requested export. The archive is a blob of extension tar (6) in the blob
-- store, held by one reference in `blobs` while the row is ready, so the weekly sweep of
-- blob.gc keeps it and exports.expire gives it back. `downloaded_at` is set when the status
-- route first hands out the link, so the audit row `export.downloaded` is written once per
-- export and a poll loop cannot flood the audit log.
CREATE TABLE exports (
    id            BIGINT PRIMARY KEY,
    user_id       BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    state         SMALLINT NOT NULL DEFAULT 0,       -- 0 queued, 1 ready, 2 failed, 3 expired
    blob_key      BYTEA,
    byte_size     BIGINT,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at    TIMESTAMPTZ,
    downloaded_at TIMESTAMPTZ
);
CREATE INDEX exports_user ON exports (user_id, created_at DESC);
CREATE INDEX exports_expiry ON exports (expires_at) WHERE state = 1;
