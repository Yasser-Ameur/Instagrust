-- Indexes for a user's purge in sn-graph (DECISIONS Revision 41). The purge deletes the
-- notifications the user acted in and the mutes of the user, under the user's row lock;
-- notifications_dedup leads with the recipient and the primary key of mutes with the muter, so
-- without these each was a scan of the whole table: 310 ms for 28 rows of a million
-- notifications, a time every purge held its locks.
-- CREATE INDEX CONCURRENTLY is not used, as in 0009: the migrator sends a file as one
-- multi-statement query, which runs in one transaction.
CREATE INDEX notifications_actor ON notifications (actor_id) WHERE actor_id IS NOT NULL;
CREATE INDEX mutes_muted ON mutes (muted_id);
