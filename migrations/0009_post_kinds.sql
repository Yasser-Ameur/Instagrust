-- Indexes on post_id for comments and not interested marks (DECISIONS Revision 35). A user's
-- purge reads the comments and the marks on that user's posts, and the foreign keys of both
-- tables check them when the posts are deleted; without an index on post_id alone each is a
-- scan of the whole table (comments_post holds visible comments only, and the primary key of
-- not_interested leads with the user), which held a 5,000 post account's purge for 42 s.
--
-- CREATE INDEX CONCURRENTLY is not used: the migrator sends a file as one multi-statement
-- query, which PostgreSQL runs as a transaction block, and refuses it there (as in 0007). The
-- build holds SHARE on both tables: readers go on, and writes to comments and not_interested
-- wait until it commits (measured in DECISIONS Revision 35).
--
-- The migration sets no statement limit of its own transaction, so a pool that sets one (the 5
-- seconds of `snd migrate`) cancels neither the wait below nor the builds.
SET LOCAL statement_timeout = 0;
-- Both tables are taken in SHARE mode without waiting, inside a subtransaction, so the
-- migration never holds one while it waits for the other; a try that cannot have both gives up
-- the one it had. Tries are about 100 ms apart. If both cannot be had within 5 seconds it stops
-- with the error below and changes nothing.
DO $$
DECLARE
    deadline TIMESTAMPTZ := clock_timestamp() + INTERVAL '5 seconds';
BEGIN
    LOOP
        BEGIN
            LOCK TABLE comments IN SHARE MODE NOWAIT;
            LOCK TABLE not_interested IN SHARE MODE NOWAIT;
            RETURN;
        EXCEPTION WHEN lock_not_available THEN
            NULL;
        END;
        IF clock_timestamp() >= deadline THEN
            RAISE EXCEPTION 'migration 0009 could not lock comments and not_interested within 5 seconds; run it in a quieter window';
        END IF;
        PERFORM pg_sleep(0.1);
    END LOOP;
END
$$;
CREATE INDEX comments_post_all ON comments (post_id);
CREATE INDEX not_interested_post ON not_interested (post_id);
