-- Grants by default privileges, and the append-only audit log. Runs as sn_owner (DESIGN 4.3.0),
-- after sqlx created _sqlx_migrations, so the default privileges never reach that table.
REVOKE ALL ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO sn_app;
ALTER DEFAULT PRIVILEGES FOR ROLE sn_owner IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO sn_app;
ALTER DEFAULT PRIVILEGES FOR ROLE sn_owner IN SCHEMA public GRANT USAGE, SELECT, UPDATE ON SEQUENCES TO sn_app;
ALTER DEFAULT PRIVILEGES FOR ROLE sn_owner IN SCHEMA public REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC;
CREATE TABLE audit_log (
    id          BIGINT PRIMARY KEY,
    at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    actor_id    BIGINT,
    action      TEXT NOT NULL,
    object_type TEXT NOT NULL,
    object_id   BIGINT NOT NULL,
    detail      TEXT NOT NULL,                      -- JSON text exactly as hashed (not JSONB, which would reorder it)
    prev_hash   BYTEA NOT NULL,                     -- 32 zero bytes for the first row
    hash        BYTEA NOT NULL                      -- see the encoding below
);
-- hash = SHA-256(prev_hash (32 bytes) || id (i64 BE) || at (microseconds since the Unix epoch, i64 BE)
--   || actor_id (i64 BE, 0 when NULL) || len(action) (u32 BE) || action || len(object_type) (u32 BE)
--   || object_type || object_id (i64 BE) || len(detail) (u32 BE) || detail), computed by sn_db::audit.
REVOKE UPDATE, DELETE, TRUNCATE ON audit_log FROM sn_app;
-- A row more than 60 s ahead of the clock, by the time in its id or by `at`, is refused, so no
-- forged row can make every append wait for the clock. A non positive id is refused too: it
-- would sort before every minted id and become the head of the chain. An id holds 41 bits of milliseconds
-- since sn_core::EPOCH_UNIX_MS (1767225600000, 2026-01-01T00:00:00Z) above 22 bits of node and
-- sequence. The function is owned by sn_owner; only the table owner may disable the trigger.
CREATE FUNCTION audit_log_refuse_future() RETURNS trigger
    LANGUAGE plpgsql SET search_path = public
    AS $$
BEGIN
    IF NEW.id <= 0 THEN
        RAISE EXCEPTION 'audit_log id % is not positive', NEW.id
            USING ERRCODE = 'check_violation';
    END IF;
    IF (NEW.id >> 22) + 1767225600000 > (extract(epoch FROM clock_timestamp()) * 1000)::bigint + 60000
       OR NEW.at > clock_timestamp() + interval '60 seconds' THEN
        RAISE EXCEPTION 'audit_log row % is more than 60 s ahead of the clock', NEW.id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER audit_log_refuse_future BEFORE INSERT ON audit_log
    FOR EACH ROW EXECUTE FUNCTION audit_log_refuse_future();
-- Pruning never reaches a row inside the 3 year retention, whatever date the caller passes.
CREATE FUNCTION audit_prune(before TIMESTAMPTZ) RETURNS BIGINT
    LANGUAGE sql SECURITY DEFINER SET search_path = public
    AS $$ WITH d AS (DELETE FROM audit_log WHERE at < least(before, now() - interval '3 years') RETURNING 1) SELECT count(*) FROM d $$;
GRANT EXECUTE ON FUNCTION audit_prune(TIMESTAMPTZ) TO sn_app;
