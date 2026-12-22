-- Function privileges. A function is executable by PUBLIC unless that is revoked, and a default
-- privilege given IN SCHEMA cannot revoke the global default, so migration 0000 left every function
-- it created executable by PUBLIC (contained only because schema USAGE is revoked from PUBLIC).
-- The existing functions lose the PUBLIC entry, the owner's global default drops it for every
-- function created from here on, and the application role keeps exactly what it may call.
REVOKE EXECUTE ON FUNCTION audit_prune(TIMESTAMPTZ) FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION audit_log_refuse_future() FROM PUBLIC;
ALTER DEFAULT PRIVILEGES FOR ROLE sn_owner REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC;
GRANT EXECUTE ON FUNCTION audit_prune(TIMESTAMPTZ) TO sn_app;
CREATE TABLE blobs (
    key        BYTEA NOT NULL CHECK (octet_length(key) = 32),
    ext        SMALLINT NOT NULL,                   -- Ext 1 jpg, 2 m3u8, 3 m4s, 4 mp4, 5 bin, 6 tar
    byte_size  BIGINT NOT NULL,
    refcount   INTEGER NOT NULL CHECK (refcount >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    zero_since TIMESTAMPTZ,                         -- set when refcount reaches 0
    PRIMARY KEY (key, ext)
);
CREATE INDEX blobs_zero ON blobs (zero_since) WHERE refcount = 0;
CREATE TABLE uploads (
    id            BIGINT PRIMARY KEY,
    owner_id      BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    purpose       SMALLINT NOT NULL,                -- UploadPurpose 1..8
    declared_size BIGINT NOT NULL,
    received_size BIGINT NOT NULL DEFAULT 0,
    content_type  TEXT NOT NULL,
    state         SMALLINT NOT NULL DEFAULT 0,      -- 0 receiving, 1 complete, 2 abandoned
    result_media  BIGINT,
    result_blob   BYTEA,
    result_ext    SMALLINT,
    registered_at TIMESTAMPTZ,                      -- ciphertext purposes: set by Media::claim_ciphertext
    released_at   TIMESTAMPTZ,                      -- ciphertext purposes: set by Media::release_blob
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at    TIMESTAMPTZ NOT NULL              -- created_at + 24 h
);
CREATE INDEX uploads_receiving ON uploads (expires_at) WHERE state = 0;
CREATE INDEX uploads_unregistered ON uploads (created_at) WHERE state = 1 AND result_blob IS NOT NULL AND registered_at IS NULL;
CREATE INDEX uploads_finished ON uploads (created_at) WHERE state IN (1, 2);
CREATE INDEX uploads_unregistered_blob ON uploads (result_blob, result_ext) WHERE state = 1 AND result_blob IS NOT NULL AND registered_at IS NULL;
CREATE INDEX uploads_owner_receiving ON uploads (owner_id) WHERE state = 0;
CREATE INDEX uploads_registered_blob ON uploads (owner_id, result_blob, result_ext) WHERE registered_at IS NOT NULL AND released_at IS NULL;
CREATE TABLE media_assets (
    id           BIGINT PRIMARY KEY,
    owner_id     BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    purpose      SMALLINT NOT NULL,                 -- UploadPurpose of the upload
    state        SMALLINT NOT NULL,                 -- 0 uploaded, 1 processing, 2 ready, 3 failed, 4 deleted
    failure      TEXT,                              -- FailCode string
    attached_at  TIMESTAMPTZ,
    width        INTEGER,
    height       INTEGER,
    duration_ms  INTEGER,
    thumbhash    BYTEA,
    content_hash BYTEA NOT NULL,                    -- SHA-256 of the uploaded original
    staging_file TEXT,                              -- relative to storage root; NULL after processing
    byte_size    BIGINT NOT NULL DEFAULT 0,         -- sum of its files, counted in user_storage
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX media_owner_open ON media_assets (owner_id) WHERE state IN (0, 1);
CREATE INDEX media_unattached ON media_assets (created_at) WHERE attached_at IS NULL AND state IN (0, 1, 2, 3);
CREATE INDEX media_failed ON media_assets (updated_at) WHERE state = 3;
CREATE TABLE media_files (
    media_id     BIGINT NOT NULL REFERENCES media_assets(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,                     -- img_1080, img_640, img_320, poster, hls/master.m3u8, hls/720/seg_00003.m4s
    blob_key     BYTEA NOT NULL,
    blob_ext     SMALLINT NOT NULL,
    width        INTEGER,
    height       INTEGER,
    bitrate_kbps INTEGER,
    byte_size    BIGINT NOT NULL,
    PRIMARY KEY (media_id, name)
);
CREATE INDEX media_files_blob ON media_files (blob_key, blob_ext);
CREATE TABLE blocked_hashes (
    content_hash BYTEA PRIMARY KEY,
    action_id    BIGINT NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE evidence_holds (
    blob_key   BYTEA NOT NULL,
    blob_ext   SMALLINT NOT NULL,
    report_id  BIGINT NOT NULL,
    until      TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (blob_key, blob_ext, report_id)
);
CREATE TABLE user_storage (
    user_id     BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    total_bytes BIGINT NOT NULL DEFAULT 0,          -- bytes of blobs this user's uploads hold
    day         DATE NOT NULL DEFAULT current_date,
    day_bytes   BIGINT NOT NULL DEFAULT 0           -- declared upload bytes started on `day`
);
