-- The per-row tables hold profiled rows only (DESIGN 4.8.2): a page served non-profiled leaves
-- counts in feed_totals and nothing else, so no row here can lack its viewer or its request id.
CREATE TABLE feed_impressions (
    ts            TIMESTAMPTZ NOT NULL,             -- exact time of serving
    request_id    BYTEA NOT NULL,                   -- 16 random bytes per profiled page
    viewer_id     BIGINT NOT NULL,
    surface       SMALLINT NOT NULL,
    feed_mode     SMALLINT NOT NULL,
    model_version TEXT NOT NULL,                    -- "ranked-0", later "ranked-<hash>"
    position      SMALLINT NOT NULL,
    post_id       BIGINT NOT NULL,
    author_id     BIGINT NOT NULL,
    post_kind     SMALLINT NOT NULL,
    score         REAL,
    features      REAL[]                            -- FEATURES_V1 order
) PARTITION BY RANGE (ts);
CREATE TABLE view_events (
    ts                TIMESTAMPTZ NOT NULL,
    request_id        BYTEA NOT NULL,
    viewer_id         BIGINT NOT NULL,
    post_id           BIGINT NOT NULL,
    position          SMALLINT NOT NULL,
    dwell_ms          INTEGER NOT NULL CHECK (dwell_ms >= 0),
    watch_ms          INTEGER,
    video_duration_ms INTEGER,
    completed         BOOLEAN NOT NULL
) PARTITION BY RANGE (ts);
CREATE TABLE engagement_events (
    ts         TIMESTAMPTZ NOT NULL,
    viewer_id  BIGINT NOT NULL,
    post_id    BIGINT,
    author_id  BIGINT NOT NULL,
    kind       SMALLINT NOT NULL,                   -- EngagementKind
    request_id BYTEA NOT NULL                       -- the profiled page the engagement came from
) PARTITION BY RANGE (ts);
-- Non-profiled impressions and views, as counts only: one row per UTC hour, surface and mode as
-- served, written once after the hour has ended. A ranked request served non-profiled is
-- 'ranked_non_profiled', never 'ranked'.
CREATE TABLE feed_totals (
    hour        TIMESTAMPTZ NOT NULL
                CHECK (hour = date_trunc('hour', hour AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'),
    surface     SMALLINT NOT NULL,
    feed_mode   TEXT NOT NULL CHECK (feed_mode IN ('chronological', 'popular', 'ranked_non_profiled')),
    impressions BIGINT NOT NULL CHECK (impressions >= 0),
    views       BIGINT NOT NULL CHECK (views >= 0),
    PRIMARY KEY (hour, surface, feed_mode)
);
-- The application role appends and reads; it deletes only per-row data, for EventLog::purge_user.
-- It never updates or truncates. The partitions get the same grants when the function makes them.
REVOKE ALL ON feed_impressions, view_events, engagement_events, feed_totals FROM sn_app;
GRANT SELECT, INSERT, DELETE ON feed_impressions, view_events, engagement_events TO sn_app;
GRANT SELECT, INSERT ON feed_totals TO sn_app;
-- Creates the daily partitions from today to 31 days ahead and drops those older than 90 days
-- or dated past that horizon,
-- every date a UTC date whatever the session's time zone, and deletes totals older than 90 days.
-- It takes no argument: the application role calls it (the events.partitions job, and the
-- flusher when an insert finds no partition) and it runs as the owner, so no caller chooses what
-- it creates or drops. One call at a time per database: a second caller gets NULL at once, and
-- the flusher's repair calls again until it gets a number or 10 s have passed. Every lock it
-- takes waits at most 1 s, so the flusher's inserts queue behind it for at most about 1 s per
-- lock. A creation that fails, a lock it cannot get included, fails the call. Each drop runs on
-- its own: one that fails for any reason (a long reader holding its lock, an object of the
-- owner's that depends on it) raises a warning and is left for a later run, and the rest of the
-- call commits. The drops go oldest first. A drop that waits out its lock keeps inserts into its
-- parent waiting, so once two drops have had to wait, every later drop of the call is tried with
-- a lock timeout of 1 ms: a held partition never blocks a free one, and drops make inserts wait
-- at most about 2 s per call. The call returns the number of expired partitions it did not drop.
CREATE FUNCTION ensure_event_partitions() RETURNS INTEGER
    LANGUAGE plpgsql SECURITY DEFINER SET search_path = public SET lock_timeout = '1s' AS $$
DECLARE
  today CONSTANT DATE := (now() AT TIME ZONE 'UTC')::date;
  d DATE; t TEXT; p TEXT;
  skipped INTEGER := 0;
  waited INTEGER := 0;
BEGIN
  IF NOT pg_try_advisory_xact_lock(727050) THEN
    RETURN NULL;
  END IF;
  FOREACH t IN ARRAY ARRAY['feed_impressions', 'view_events', 'engagement_events'] LOOP
    FOR i IN 0 .. 31 LOOP
      d := today + i;
      p := t || '_' || to_char(d, 'YYYYMMDD');
      CONTINUE WHEN to_regclass(p) IS NOT NULL;
      EXECUTE format('CREATE TABLE %I PARTITION OF %I FOR VALUES FROM (%L) TO (%L)', p, t,
                     to_char(d, 'YYYY-MM-DD') || ' 00:00:00+00', to_char(d + 1, 'YYYY-MM-DD') || ' 00:00:00+00');
      EXECUTE format('CREATE INDEX %I ON %I USING brin (ts)', p || '_ts', p);
      EXECUTE format('CREATE INDEX %I ON %I (request_id)', p || '_req', p);
      EXECUTE format('CREATE INDEX %I ON %I (viewer_id, ts)', p || '_viewer', p);
      EXECUTE format('REVOKE ALL ON %I FROM sn_app', p);
      EXECUTE format('GRANT SELECT, INSERT, DELETE ON %I TO sn_app', p);
    END LOOP;
  END LOOP;
  FOR p IN SELECT c.relname FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid JOIN pg_class pc ON pc.oid = i.inhparent
           WHERE pc.relname IN ('feed_impressions', 'view_events', 'engagement_events')
             AND to_date(right(c.relname, 8), 'YYYYMMDD') NOT BETWEEN today - 90 AND today + 31
           ORDER BY to_date(right(c.relname, 8), 'YYYYMMDD'), c.relname LOOP
    BEGIN
      EXECUTE format('DROP TABLE %I', p);
    EXCEPTION
      WHEN lock_not_available THEN
        RAISE WARNING 'partition % is in use; a later run drops it', p;
        waited := waited + 1;
        skipped := skipped + 1;
        IF waited = 2 THEN
          PERFORM set_config('lock_timeout', '1ms', true);
        END IF;
      WHEN OTHERS THEN
        RAISE WARNING 'partition % was not dropped (%: %); a later run tries again', p, SQLSTATE, SQLERRM;
        skipped := skipped + 1;
    END;
  END LOOP;
  PERFORM set_config('lock_timeout', '1s', true);
  DELETE FROM feed_totals WHERE hour < (today - 90)::timestamp AT TIME ZONE 'UTC';
  RETURN skipped;
END $$;
GRANT EXECUTE ON FUNCTION ensure_event_partitions() TO sn_app;
SELECT ensure_event_partitions();
