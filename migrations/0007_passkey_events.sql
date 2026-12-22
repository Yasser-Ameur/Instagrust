-- Two changes for passkeys, before any is deployed. Run it with the server stopped or in a quiet
-- window: once it has its locks, every reader and writer of passkeys and audit_log waits until it
-- commits, which includes the build of the index below (measured in DECISIONS Revision 26).
--
-- The migration sets no statement limit of its own transaction, so a pool that sets one (the 5
-- seconds of `snd migrate`) neither cancels the wait below nor the index build.
SET LOCAL statement_timeout = 0;
-- It then takes ACCESS EXCLUSIVE on both tables, never holding one while it waits for the other:
-- each try asks for both without waiting, inside a subtransaction, and a try that cannot have
-- both gives up the one it had. Tries are about 100 ms apart. If both cannot be had within 5
-- seconds it stops with the error below, and changes nothing. Once it holds both, no lock is
-- upgraded halfway, so nothing deadlocks.
DO $$
DECLARE
    deadline TIMESTAMPTZ := clock_timestamp() + INTERVAL '5 seconds';
BEGIN
    LOOP
        BEGIN
            LOCK TABLE passkeys IN ACCESS EXCLUSIVE MODE NOWAIT;
            LOCK TABLE audit_log IN ACCESS EXCLUSIVE MODE NOWAIT;
            RETURN;
        EXCEPTION WHEN lock_not_available THEN
            NULL;
        END;
        IF clock_timestamp() >= deadline THEN
            RAISE EXCEPTION 'migration 0007 could not lock passkeys and audit_log within 5 seconds; stop the server or run it in a quiet window';
        END IF;
        PERFORM pg_sleep(0.1);
    END LOOP;
END
$$;

-- 1. A passkey row keeps the sealer id and the sequence number of the last sign in token it
-- accepted, so a sign in token is used once per passkey without any record kept in memory. It
-- also keeps the counter before its last use and the time of the use before that, so a sign
-- in, which names no passkey at its start, is checked against the counter stored when its
-- token was issued. Adding columns with no default changes only the catalog.
ALTER TABLE passkeys ADD COLUMN last_sealer BIGINT, ADD COLUMN last_token_seq BIGINT,
    ADD COLUMN prior_counter BIGINT, ADD COLUMN prior_used_at TIMESTAMPTZ;

-- 2. A suspected passkey clone is a security event the user sees, so the partial index of the
-- security events takes its action. The new index is built beside the old one, the old one
-- dropped and the new one renamed, all under the lock taken above. CREATE INDEX CONCURRENTLY is
-- not used: the migrator sends a file as one multi-statement query, which PostgreSQL runs as a
-- transaction block, and refuses it there.
CREATE INDEX audit_log_user_events_new ON audit_log (object_id, at DESC, id DESC)
    WHERE object_type = 'user' AND action IN ('auth.recovery_used', 'auth.password_changed',
        'auth.passkey_added', 'auth.passkey_removed', 'auth.recovery_codes_regenerated',
        'identity.rotated', 'identity.reset', 'device.certified', 'device.revoked',
        'auth.login_failed_burst', 'auth.passkey_clone_suspected');
DROP INDEX audit_log_user_events;
ALTER INDEX audit_log_user_events_new RENAME TO audit_log_user_events;
