-- The content hash a complete computed for a media upload, kept so a repeated complete of the
-- same bytes (one refused as blocked content, say) does not hash them again (DESIGN 4.9.1).
ALTER TABLE uploads ADD COLUMN content_hash BYTEA;

-- The owner indexes `Media::purge_user` and the export read a user's rows through (DESIGN 4.3.4,
-- 6.2). `media_owner` holds the purge batch's order, so its plan reads one batch, and serves the
-- purge's delete of the released assets; on owner_id alone the planner kept the primary key.
-- Beside 10 million rows of other users the purge took 11.1 s with these indexes and 122.6 s with
-- indexes on owner_id alone.
CREATE INDEX media_owner ON media_assets (owner_id, id);
CREATE INDEX uploads_owner ON uploads (owner_id);
