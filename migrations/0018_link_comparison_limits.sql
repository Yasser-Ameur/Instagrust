-- Revision 77. The server counts the version of the backup record itself, so a
-- value chosen by a client cannot hold it (DESIGN 4.10.9).
ALTER TABLE backups RENAME COLUMN counter TO version;

-- The comparison of a device link cannot be stalled from a session (DESIGN 4.10.9): a pending
-- device takes a few hellos in its life, an account a few an hour, and a row that holds a reveal
-- refuses a new hello. The log holds one line a hello and is pruned by devices.gc.
ALTER TABLE devices ADD COLUMN link_hellos INTEGER NOT NULL DEFAULT 0;
-- Hellos given back to the device by the source choosing another code: three in its life.
ALTER TABLE devices ADD COLUMN link_refunds INTEGER NOT NULL DEFAULT 0;

CREATE TABLE link_hello_log (
    user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX link_hello_log_user_at ON link_hello_log (user_id, at);

-- A hello carries the commitment of the code it was made for, so B ignores one made for an earlier
-- code. The rows are public values that live minutes: dropping them here costs a person one retry.
DELETE FROM link_sas;
ALTER TABLE link_sas ADD COLUMN commitment BYTEA NOT NULL CHECK (octet_length(commitment) = 16);

-- An upload names the session that made it, so a refused backup PUT releases only an upload of its
-- own session (a session is bound to one device) and not the pending upload of another device
-- (DESIGN 4.10.9). A row without it, made by a test or an earlier build, is the caller's by owner.
ALTER TABLE uploads ADD COLUMN session_id BIGINT;
