-- What a joining device is told with its Welcome (DESIGN 4.3.10, DECISIONS Revision 56).
-- The server writes these four columns when it accepts the commit that adds the device, from its
-- own state at that moment and never from the sender's request: the group the Welcome is for, the
-- epoch the group is in after the commit, every device that is a leaf of the tree after it and the
-- devices this commit added, the last two as ["<device id>",...] in ascending order: device ids as
-- decimal strings and no user id, since no chat table may name a purged user.
-- No chat_welcomes row can exist yet, because no code wrote one before this migration, so the
-- columns carry no default.
ALTER TABLE chat_welcomes
    ADD COLUMN group_id BYTEA NOT NULL,
    ADD COLUMN epoch    BIGINT NOT NULL,
    ADD COLUMN roster   JSONB NOT NULL,
    ADD COLUMN added    JSONB NOT NULL;

-- The key packages the claim route took for one pending add, at most 2 in
-- the row's life. Rows that exist before the migration have taken none through the route.
ALTER TABLE pending_device_adds
    ADD COLUMN claims SMALLINT NOT NULL DEFAULT 0 CHECK (claims BETWEEN 0 AND 2);
