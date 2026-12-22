-- Chat: conversations, membership, devices in a conversation, pending adds and removals,
-- stored ciphertext, welcomes and attachment blobs (DESIGN 4.3.10). Grants come from the default
-- privileges of 0000. This file refers only to users (0001) and devices (0011). The chat core
-- writes conversations, members, devices, pending adds and removals; the messaging routes write
-- chat_messages, chat_welcomes and attachment_blobs.
CREATE TABLE conversations (
    id            BIGINT PRIMARY KEY,
    group_id      BYTEA NOT NULL UNIQUE CHECK (octet_length(group_id) BETWEEN 16 AND 64),
    is_direct     BOOLEAN NOT NULL,
    direct_key    BYTEA UNIQUE,                     -- direct only: smaller user id be8 || larger user id be8
    admin_user_id BIGINT,                           -- group only: the member who may remove others
    created_by    BIGINT REFERENCES users(id) ON DELETE SET NULL,
    epoch         BIGINT NOT NULL DEFAULT 0,
    next_seq      BIGINT NOT NULL DEFAULT 1,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (is_direct = (direct_key IS NOT NULL))
);
CREATE TABLE conversation_members (
    conversation_id BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    user_id         BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    state           SMALLINT NOT NULL,              -- 0 requested, 1 accepted, 2 left, 3 declined, 4 removed
    added_by        BIGINT REFERENCES users(id) ON DELETE SET NULL, -- the member who added this one; NULL once that user is purged
    joined_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (conversation_id, user_id)
);
CREATE INDEX conversation_members_user ON conversation_members (user_id) WHERE state IN (0, 1);
CREATE TABLE conversation_devices (
    conversation_id BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    device_id       BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    added_at_seq    BIGINT NOT NULL,                -- first seq this device may fetch
    acked_seq       BIGINT NOT NULL DEFAULT 0,
    stale           BOOLEAN NOT NULL DEFAULT false, -- rejoin in progress: still in the tree, delivery skips it, the readd commit clears it
    PRIMARY KEY (conversation_id, device_id)
);
CREATE INDEX conversation_devices_device ON conversation_devices (device_id);
CREATE TABLE pending_device_adds (
    conversation_id BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    device_id       BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    readd           BOOLEAN NOT NULL DEFAULT false, -- rejoin: the commit removes the old leaf and adds the new one
    claimed_by      BIGINT,                         -- member device holding the add
    claimed_until   TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (conversation_id, device_id)
);
CREATE INDEX pending_device_adds_device ON pending_device_adds (device_id);
CREATE INDEX pending_device_adds_claimed_by ON pending_device_adds (claimed_by) WHERE claimed_by IS NOT NULL;
CREATE TABLE pending_removals (
    conversation_id BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    device_id       BIGINT NOT NULL,
    reason          SMALLINT NOT NULL,              -- 1 revoked, 2 member left, 3 member removed, 4 member declined, 5 identity reset
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (conversation_id, device_id)
);
CREATE TABLE chat_messages (
    conversation_id  BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    seq              BIGINT NOT NULL,
    sender_device_id BIGINT NOT NULL,
    client_msg_id    BYTEA NOT NULL CHECK (octet_length(client_msg_id) = 16),
    content_type     SMALLINT NOT NULL,             -- 1 application, 2 proposal, 3 commit
    epoch            BIGINT NOT NULL,
    body             BYTEA NOT NULL,
    declared         JSONB,                         -- commits: {"adds":[Id],"removes":[Id]}
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (conversation_id, seq),
    UNIQUE (conversation_id, sender_device_id, client_msg_id)
);
CREATE INDEX chat_messages_age ON chat_messages (created_at);
CREATE TABLE chat_welcomes (
    id              BIGINT PRIMARY KEY,
    device_id       BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    conversation_id BIGINT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    commit_seq      BIGINT NOT NULL,
    body            BYTEA NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX chat_welcomes_device ON chat_welcomes (device_id);
CREATE INDEX chat_welcomes_age ON chat_welcomes (created_at);
CREATE TABLE attachment_blobs (
    blob_key    BYTEA PRIMARY KEY,
    uploader_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    byte_size   BIGINT NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX attachment_blobs_age ON attachment_blobs (created_at);
