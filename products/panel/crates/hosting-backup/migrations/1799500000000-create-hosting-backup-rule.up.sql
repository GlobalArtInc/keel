CREATE TABLE hosting_backup_rule (
    id          TEXT PRIMARY KEY,
    scope       TEXT NOT NULL CHECK (scope IN ('sites', 'databases')),
    server_id   TEXT,
    enabled     BOOLEAN NOT NULL,
    schedule    TEXT NOT NULL,
    keep_local  INTEGER NOT NULL CHECK (keep_local BETWEEN 0 AND 30),
    keep_remote INTEGER NOT NULL CHECK (keep_remote BETWEEN 0 AND 365),
    storage_id  TEXT,
    next_at     TIMESTAMPTZ NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL,
    CHECK (keep_local > 0 OR (storage_id IS NOT NULL AND keep_remote > 0))
);

CREATE UNIQUE INDEX hosting_backup_rule_scope ON hosting_backup_rule (scope) WHERE server_id IS NULL;
CREATE UNIQUE INDEX hosting_backup_rule_server ON hosting_backup_rule (scope, server_id) WHERE server_id IS NOT NULL;

ALTER TABLE hosting_backup_schedule
    ADD COLUMN mode TEXT NOT NULL DEFAULT 'own' CHECK (mode IN ('own', 'off')),
    ADD COLUMN keep_local INTEGER CHECK (keep_local BETWEEN 0 AND 30),
    ADD COLUMN keep_remote INTEGER CHECK (keep_remote BETWEEN 0 AND 365),
    ADD COLUMN storage_id TEXT;

ALTER TABLE hosting_backup
    ADD COLUMN local BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN digest TEXT,
    ADD COLUMN tag TEXT,
    ADD COLUMN storage_id TEXT,
    ADD COLUMN keep_remote INTEGER CHECK (keep_remote BETWEEN 0 AND 365),
    ADD COLUMN unsent TEXT;
