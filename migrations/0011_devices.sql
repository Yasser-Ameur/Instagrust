-- Devices, key packages, history transfers and backups (DESIGN 4.3.9), and the device a session
-- is bound to. Grants come from the default privileges of 0000. This file refers only to users
-- and sessions (0001), so it applies whether or not 0010 has run before it.
--
-- The column on sessions needs ACCESS EXCLUSIVE on sessions for a moment (no rewrite: the
-- column is nullable with no default). As in 0007, the lock is asked for without waiting, about
-- every 100 ms for 5 seconds, so the migration never queues every session lookup behind it; if
-- it cannot have the lock it stops with the error below and changes nothing.
SET LOCAL statement_timeout = 0;
DO $$
DECLARE
    deadline TIMESTAMPTZ := clock_timestamp() + INTERVAL '5 seconds';
BEGIN
    LOOP
        BEGIN
            LOCK TABLE sessions IN ACCESS EXCLUSIVE MODE NOWAIT;
            RETURN;
        EXCEPTION WHEN lock_not_available THEN
            NULL;
        END;
        IF clock_timestamp() >= deadline THEN
            RAISE EXCEPTION 'migration 0011 could not lock sessions within 5 seconds; stop the server or run it in a quiet window';
        END IF;
        PERFORM pg_sleep(0.1);
    END LOOP;
END
$$;
CREATE TABLE devices (
    id            BIGINT PRIMARY KEY,
    user_id       BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name          TEXT NOT NULL CHECK (char_length(name) <= 64),           -- shown to the owner only
    signature_key BYTEA NOT NULL CHECK (octet_length(signature_key) = 32),
    certificate   BYTEA CHECK (octet_length(certificate) = 64),  -- under identities.identity_key at identity_seq
    identity_seq  BIGINT,                           -- the identity key generation that signed it
    issued_at_ms  BIGINT,
    expires_at_ms BIGINT,                           -- at most 14 days after issued_at_ms; renewed by an active device
    certified_at  TIMESTAMPTZ,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_at    TIMESTAMPTZ
);
CREATE INDEX devices_user ON devices (user_id) WHERE revoked_at IS NULL;
CREATE INDEX devices_pending ON devices (created_at) WHERE certified_at IS NULL AND revoked_at IS NULL;
CREATE INDEX devices_revoked ON devices (revoked_at) WHERE revoked_at IS NOT NULL;
-- One device row per signature key, across users and revoked rows: RFC 9420 needs distinct
-- signature keys in a group's tree, and a user must not serve another's device key.
CREATE UNIQUE INDEX devices_signature_key ON devices (signature_key);
-- The device whose registration the session made (DECISIONS Revision 43): a session rotates the
-- identity, certifies and revokes its own device without step up only through this binding, and
-- revoking the device ends the session.
ALTER TABLE sessions ADD COLUMN device_id BIGINT REFERENCES devices(id) ON DELETE SET NULL;
CREATE INDEX sessions_device ON sessions (device_id) WHERE device_id IS NOT NULL;
CREATE TABLE key_packages (
    id          BIGINT PRIMARY KEY,
    device_id   BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    key_package BYTEA NOT NULL CHECK (octet_length(key_package) <= 4096),
    last_resort BOOLEAN NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX key_packages_device ON key_packages (device_id, id) WHERE NOT last_resort;
CREATE UNIQUE INDEX key_packages_last_resort ON key_packages (device_id) WHERE last_resort;
CREATE TABLE history_transfers (
    target_device_id BIGINT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    source_device_id BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    blob_key         BYTEA NOT NULL,
    byte_size        BIGINT NOT NULL,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at       TIMESTAMPTZ NOT NULL           -- created_at + 7 days
);
CREATE TABLE backups (
    user_id        BIGINT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    device_id      BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE, -- the one device allowed to write it
    blob_key       BYTEA NOT NULL,
    byte_size      BIGINT NOT NULL,
    kdf_salt       BYTEA NOT NULL CHECK (octet_length(kdf_salt) = 16),
    format_version INTEGER NOT NULL,
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);
