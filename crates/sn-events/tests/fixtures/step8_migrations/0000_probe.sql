-- A function under the partition function's name that records each call, so a test sees
-- whether a new test database calls it (DESIGN 6.5, step 8).
CREATE TABLE step8_calls (at TIMESTAMPTZ NOT NULL DEFAULT now());
CREATE FUNCTION ensure_event_partitions() RETURNS BOOLEAN
    LANGUAGE sql AS $$ INSERT INTO step8_calls DEFAULT VALUES RETURNING true $$;
