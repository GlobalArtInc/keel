CREATE TABLE hosting_schedule_task (
    id          TEXT PRIMARY KEY,
    account_id  TEXT NOT NULL REFERENCES keel_account(id) ON DELETE RESTRICT,
    user_id     TEXT NOT NULL REFERENCES hosting_user(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('command', 'address')),
    command     TEXT NOT NULL,
    schedule    TEXT NOT NULL,
    timezone    TEXT NOT NULL,
    run_seconds BIGINT NOT NULL,
    enabled     BOOLEAN NOT NULL,
    tell        BOOLEAN NOT NULL,
    tell_after  INTEGER NOT NULL,
    confirmed   BOOLEAN NOT NULL DEFAULT false,
    failures    INTEGER NOT NULL DEFAULT 0,
    last_run_id TEXT,
    state       TEXT NOT NULL CHECK (state IN ('pending', 'active', 'suspended', 'error')),
    error       TEXT,
    created_at  TIMESTAMPTZ NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL
);

CREATE INDEX hosting_schedule_task_account_id ON hosting_schedule_task (account_id);
CREATE INDEX hosting_schedule_task_user_id ON hosting_schedule_task (user_id);

CREATE TABLE hosting_schedule_run (
    id          TEXT PRIMARY KEY,
    task_id     TEXT NOT NULL REFERENCES hosting_schedule_task(id) ON DELETE CASCADE,
    account_id  TEXT NOT NULL REFERENCES keel_account(id) ON DELETE RESTRICT,
    planned_at  TIMESTAMPTZ NOT NULL,
    started_at  TIMESTAMPTZ,
    finished_at TIMESTAMPTZ,
    outcome     TEXT NOT NULL CHECK (outcome IN ('running', 'done', 'failed', 'time', 'memory', 'stopped', 'interrupted', 'skipped')),
    reason      TEXT,
    exit_code   INTEGER,
    signal      INTEGER,
    manual      BOOLEAN NOT NULL,
    overlapped  BOOLEAN NOT NULL,
    output      TEXT,
    output_cut  BOOLEAN NOT NULL
);

CREATE INDEX hosting_schedule_run_task_id ON hosting_schedule_run (task_id, planned_at);
CREATE INDEX hosting_schedule_run_account_id ON hosting_schedule_run (account_id);
