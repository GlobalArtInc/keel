CREATE TABLE hosting_backup_rebuild (
    id           TEXT PRIMARY KEY,
    account_id   TEXT NOT NULL,
    user_id      TEXT NOT NULL,
    site_id      TEXT UNIQUE,
    name         TEXT NOT NULL,
    state        TEXT NOT NULL CHECK (state IN ('waiting', 'queued', 'running', 'done', 'partial', 'failed')),
    step         TEXT CHECK (step IN ('fetching', 'unpacking', 'importing')),
    backup_id    TEXT,
    databases    JSONB NOT NULL DEFAULT '[]',
    postgres     JSONB NOT NULL DEFAULT '[]',
    error        TEXT,
    error_params JSONB,
    task_id      TEXT,
    started_at   TIMESTAMPTZ,
    finished_at  TIMESTAMPTZ,
    created_at   TIMESTAMPTZ NOT NULL,
    updated_at   TIMESTAMPTZ NOT NULL
);

CREATE UNIQUE INDEX hosting_backup_rebuild_user ON hosting_backup_rebuild (user_id) WHERE site_id IS NULL;
