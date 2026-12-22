-- Reports, notices, moderation actions and statements of reasons (DESIGN 4.3.8). The tables are
-- new, so nothing waits on this migration.
CREATE TABLE reports (
    id                    BIGINT PRIMARY KEY,
    source                SMALLINT NOT NULL,        -- 1 user_report, 2 notice
    reporter_id           BIGINT REFERENCES users(id) ON DELETE SET NULL,
    reporter_name         TEXT CHECK (char_length(reporter_name) <= 200),
    reporter_email        TEXT CHECK (char_length(reporter_email) <= 254),
    status_token_hash     BYTEA,                    -- notices: SHA-256 of the 32 byte status token
    target_type           SMALLINT NOT NULL,        -- TargetType, 0 unknown until a moderator maps a notice URL
    target_id             BIGINT,
    target_url            TEXT CHECK (char_length(target_url) <= 2048),
    target_owner_id       BIGINT,
    category              SMALLINT NOT NULL,        -- Category, section 4.4.3
    explanation           TEXT NOT NULL CHECK (char_length(explanation) <= 5000),
    conversation_id       BIGINT,
    message_seq           BIGINT,
    message_sender_device BIGINT,
    message_epoch         BIGINT,
    message_ciphertext    BYTEA,                    -- copy of the stored envelope body, if still retained
    message_plaintext     TEXT CHECK (char_length(message_plaintext) <= 20000), -- supplied by the reporter, unverified
    state                 SMALLINT NOT NULL DEFAULT 0, -- 0 open, 1 actioned, 2 dismissed
    decided_at            TIMESTAMPTZ,
    decision_summary      TEXT CHECK (char_length(decision_summary) <= 5000), -- shown to the submitter on the status page
    created_at            TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX reports_open ON reports (created_at) WHERE state = 0;
CREATE INDEX reports_target ON reports (target_type, target_id);
CREATE INDEX reports_age ON reports (created_at);
-- A user's reports, for the purge and the export, and for the SET NULL a deleted users row
-- causes, which would otherwise scan the whole table for every account deleted.
CREATE INDEX reports_reporter ON reports (reporter_id) WHERE reporter_id IS NOT NULL;
CREATE TABLE moderation_actions (
    id              BIGINT PRIMARY KEY,
    moderator_id    BIGINT NOT NULL,                -- numeric id kept after the moderator's user is purged
    target_type     SMALLINT NOT NULL,
    target_id       BIGINT NOT NULL,
    target_owner_id BIGINT NOT NULL,
    action          SMALLINT NOT NULL,              -- 1 remove, 2 restrict, 3 suspend_user, 4 dismiss
    ground          SMALLINT NOT NULL,              -- 1 illegal_content, 2 terms
    reference       TEXT NOT NULL CHECK (char_length(reference) BETWEEN 1 AND 500),
    facts           TEXT NOT NULL CHECK (char_length(facts) BETWEEN 1 AND 5000),
    automated       BOOLEAN NOT NULL DEFAULT false,
    block_reupload  BOOLEAN NOT NULL DEFAULT false,
    preserve        BOOLEAN NOT NULL DEFAULT false,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- The actions past the retention, oldest first, for reports.prune.
CREATE INDEX moderation_actions_age ON moderation_actions (created_at);
CREATE TABLE action_reports (
    action_id BIGINT NOT NULL REFERENCES moderation_actions(id),
    report_id BIGINT NOT NULL REFERENCES reports(id) ON DELETE CASCADE,
    PRIMARY KEY (action_id, report_id)
);
-- The cascade of a report's deletion finds its links through this index, not a scan.
CREATE INDEX action_reports_report ON action_reports (report_id);
CREATE TABLE statements_of_reasons (
    id         BIGINT PRIMARY KEY,
    action_id  BIGINT NOT NULL UNIQUE REFERENCES moderation_actions(id),
    user_id    BIGINT NOT NULL,                     -- numeric id kept for the retention period
    body       JSONB NOT NULL,                      -- StatementView shape
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX statements_user ON statements_of_reasons (user_id, id DESC);
-- An action, its report links and its statement of reasons are never changed (THREAT-MODEL
-- section 6): the application role appends and reads them, and deletes them only for
-- reports.prune. It never updates or truncates them.
REVOKE ALL ON moderation_actions, action_reports, statements_of_reasons FROM sn_app;
GRANT SELECT, INSERT, DELETE ON moderation_actions, action_reports, statements_of_reasons TO sn_app;
