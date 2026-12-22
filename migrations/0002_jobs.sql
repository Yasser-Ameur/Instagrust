CREATE SEQUENCE job_lease_seq;
CREATE TABLE jobs (
    id           BIGINT PRIMARY KEY,
    kind         TEXT NOT NULL,
    dedup_key    TEXT NOT NULL,
    payload      JSONB NOT NULL,
    owner_id     BIGINT,                            -- the user whose work this is, for per user caps
    state        SMALLINT NOT NULL DEFAULT 0,       -- 0 ready, 1 running, 2 done, 3 dead
    run_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    attempts     INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 8,
    timeouts     INTEGER NOT NULL DEFAULT 0,        -- RetryOnce failures so far (section 4.2.4)
    dead_hook_failures INTEGER NOT NULL DEFAULT 0,  -- failed on_dead runs; the third marks the job dead anyway
    lease_token  BIGINT NOT NULL DEFAULT 0,
    locked_until TIMESTAMPTZ,
    last_error   TEXT,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at  TIMESTAMPTZ,
    UNIQUE (kind, dedup_key)
);
CREATE INDEX jobs_ready ON jobs (kind, run_at) WHERE state = 0;
CREATE INDEX jobs_ready_owner ON jobs (kind, owner_id, run_at) WHERE state = 0;
CREATE INDEX jobs_running ON jobs (locked_until) WHERE state = 1;
CREATE INDEX jobs_running_owner ON jobs (owner_id, kind) WHERE state = 1;
CREATE INDEX jobs_finished ON jobs (finished_at) WHERE state IN (2, 3);
