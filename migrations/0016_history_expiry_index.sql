-- The sweep of expired history transfers (DECISIONS Revision 67). `devices.gc`
-- lists the transfers whose seven days are over, oldest first, a hundred at a time. The table is
-- keyed by its target device and nothing led on `expires_at`, so every run read the whole table,
-- which holds a row for every transfer not yet fetched. The second column is the tie break the
-- statement orders by, so the scan stops after the hundred rows with no sort.
-- CREATE INDEX CONCURRENTLY is not used, as in 0009 and 0014: the migrator sends a file as one
-- multi-statement query, which runs in one transaction, and the table is small.
CREATE INDEX history_transfers_expires_at ON history_transfers (expires_at, target_device_id);
