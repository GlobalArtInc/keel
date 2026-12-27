CREATE TABLE hosting_backup_database (
    id          TEXT PRIMARY KEY,
    server_id   TEXT NOT NULL,
    server_name TEXT NOT NULL,
    database    TEXT NOT NULL,
    database_id TEXT,
    account_id  TEXT,
    owner       TEXT,
    major       INTEGER,
    file        TEXT NOT NULL UNIQUE,
    bytes       BIGINT,
    digest      TEXT,
    state       TEXT NOT NULL CHECK (state IN ('running', 'active', 'error')),
    error       TEXT,
    scheduled   BOOLEAN NOT NULL DEFAULT false,
    local       BOOLEAN NOT NULL DEFAULT true,
    storage_id  TEXT,
    keep_remote INTEGER CHECK (keep_remote BETWEEN 0 AND 365),
    unsent      TEXT,
    created_at  TIMESTAMPTZ NOT NULL,
    finished_at TIMESTAMPTZ,
    CHECK (state <> 'active' OR (bytes IS NOT NULL AND digest IS NOT NULL AND major IS NOT NULL))
);

CREATE INDEX hosting_backup_database_of ON hosting_backup_database (server_id, database, database_id, created_at DESC);
CREATE INDEX hosting_backup_database_account_id ON hosting_backup_database (account_id);

ALTER TABLE hosting_backup_rule
    ADD COLUMN every BOOLEAN,
    ADD COLUMN names JSONB,
    ADD COLUMN error TEXT,
    ADD COLUMN error_params JSONB,
    ADD COLUMN error_at TIMESTAMPTZ;
