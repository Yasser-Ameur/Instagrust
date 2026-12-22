-- The relay of the short code comparison of a device link (DESIGN 4.10.9, DECISIONS Revision 77):
-- A's random value and B's, one row for each pending target. Nothing here is secret, and the row
-- goes with its device.
CREATE TABLE link_sas (
    target_device_id BIGINT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    source_device_id BIGINT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    nonce_a          BYTEA NOT NULL CHECK (octet_length(nonce_a) = 16),
    nonce_b          BYTEA CHECK (octet_length(nonce_b) = 16),
    expires_at       TIMESTAMPTZ NOT NULL
);

-- The counter the backup holder seals inside each backup and sends with it (Revision 77). A PUT
-- whose counter is not above this one is an older record put back, and is refused.
ALTER TABLE backups ADD COLUMN counter BIGINT NOT NULL DEFAULT 0 CHECK (counter >= 0);
