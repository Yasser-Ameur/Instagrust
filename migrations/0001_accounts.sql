CREATE TABLE users (
    id                 BIGINT PRIMARY KEY,
    dense_id           INTEGER GENERATED ALWAYS AS IDENTITY UNIQUE,
    username           TEXT NOT NULL CHECK (username ~ '^[A-Za-z0-9_.]{3,30}$'),
    username_lower     TEXT GENERATED ALWAYS AS (lower(username)) STORED,
    display_name       TEXT NOT NULL DEFAULT '' CHECK (char_length(display_name) <= 64),
    bio                TEXT NOT NULL DEFAULT '' CHECK (char_length(bio) <= 300),
    avatar_media_id    BIGINT,
    avatar             JSONB,                           -- ImageRef, written when the avatar is set
    is_private         BOOLEAN NOT NULL,
    show_activity      BOOLEAN NOT NULL,
    adult_from         DATE NOT NULL,
    role               SMALLINT NOT NULL DEFAULT 0,
    state              SMALLINT NOT NULL DEFAULT 0,     -- 0 active, 1 suspended, 2 pending_deletion
    restricted         BOOLEAN NOT NULL DEFAULT false,  -- moderation restriction (CONTEXT: restriction)
    deletion_due_at    TIMESTAMPTZ,
    feed_mode_default  SMALLINT NOT NULL,               -- 3 ranked for adults, 1 chronological for minors
    reels_mode_default SMALLINT NOT NULL,               -- 3 ranked for adults, 2 popular for minors
    terms_version      INTEGER NOT NULL,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX users_username_lower ON users (username_lower text_pattern_ops);
CREATE TABLE password_credentials (
    user_id    BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    phc        TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE passkeys (
    credential_id BYTEA PRIMARY KEY,
    user_id       BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    passkey       JSONB NOT NULL,                       -- webauthn-rs Passkey, serde form
    name          TEXT NOT NULL DEFAULT '' CHECK (char_length(name) <= 64),
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at  TIMESTAMPTZ
);
CREATE INDEX passkeys_user ON passkeys (user_id);
CREATE TABLE recovery_codes (
    user_id   BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash BYTEA NOT NULL,                           -- SHA-256('sn-recovery-code-v1' || user_id (8 bytes BE) || the 12 Crockford characters, uppercased, separators removed)
    used_at   TIMESTAMPTZ,
    PRIMARY KEY (user_id, code_hash)
);
CREATE TABLE identities (                               -- written in the sign up transaction (ADR-49)
    user_id            BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    identity_key       BYTEA NOT NULL CHECK (octet_length(identity_key) = 32),   -- Ed25519 public key
    seq                BIGINT NOT NULL DEFAULT 1,       -- +1 per rotation
    prev_identity_key  BYTEA,                           -- set by a rotation
    rotation_signature BYTEA CHECK (octet_length(rotation_signature) = 64), -- old key over rotation_message
    escrow             BYTEA NOT NULL,                  -- AES-256-GCM of the seed under the recovery key (section 4.10.2)
    escrow_salt        BYTEA NOT NULL CHECK (octet_length(escrow_salt) = 16),
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    rotation_due       BOOLEAN NOT NULL DEFAULT false,  -- set when a device is revoked; cleared by a rotation or reset
    reset_at           TIMESTAMPTZ                      -- set by a reset (no old key signature); contacts warn
);
CREATE TABLE sessions (
    id               BIGINT PRIMARY KEY,
    user_id          BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash       BYTEA NOT NULL UNIQUE,             -- SHA-256 of the current 32 byte token
    prev_token_hash  BYTEA,                             -- the token before the last rotation
    prev_valid_until TIMESTAMPTZ,                       -- rotated_at + 60 s
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_seen_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    rotated_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at       TIMESTAMPTZ NOT NULL,
    ended_at         TIMESTAMPTZ,
    stepped_up_at    TIMESTAMPTZ,                       -- last passkey step up on this session
    user_agent       TEXT NOT NULL DEFAULT '' CHECK (char_length(user_agent) <= 200)
) WITH (fillfactor = 90);                            -- room on each page, so the once a minute touch of last_seen_at stays a HOT update
CREATE INDEX sessions_prev ON sessions (prev_token_hash) WHERE prev_token_hash IS NOT NULL;
CREATE INDEX sessions_user ON sessions (user_id) WHERE ended_at IS NULL;
-- sessions.prune finds both expired and idle sessions through this index; no index covers
-- last_seen_at, which the session layer touches once a minute, so the touch stays a HOT update.
CREATE INDEX sessions_prune ON sessions (coalesce(ended_at, expires_at));
CREATE TABLE invite_codes (
    code_hash  BYTEA PRIMARY KEY,                       -- SHA-256 of the 16 Crockford characters (80 bits), uppercased, separators removed
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    used_by    BIGINT REFERENCES users(id) ON DELETE SET NULL,
    used_at    TIMESTAMPTZ
);
-- The security events about one user (DESIGN 4.4.2 SecurityEvent), newest first: GET /me counts
-- those newer than the session's previous last_seen_at, GET /me/security-events pages them by
-- (at, id), and the failed login burst check looks for one in the last hour. Other actions
-- (logins, sign up) are not in the index, so no statement walks them. Statements name the
-- actions literally, so the planner can prove this predicate.
CREATE INDEX audit_log_user_events ON audit_log (object_id, at DESC, id DESC)
    WHERE object_type = 'user' AND action IN ('auth.recovery_used', 'auth.password_changed',
        'auth.passkey_added', 'auth.passkey_removed', 'auth.recovery_codes_regenerated',
        'identity.rotated', 'identity.reset', 'device.certified', 'device.revoked',
        'auth.login_failed_burst');
