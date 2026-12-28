CREATE TABLE hosting_backup_return (
    id          TEXT PRIMARY KEY,
    backup_id   TEXT NOT NULL,
    server_id   TEXT NOT NULL,
    server_name TEXT NOT NULL,
    database    TEXT NOT NULL,
    owner       TEXT,
    restored    TEXT NOT NULL,
    state       TEXT NOT NULL CHECK (state IN ('running', 'waiting', 'done', 'error')),
    error       TEXT,
    commands    TEXT,
    left_out    TEXT,
    login_left  TEXT,
    remains     TEXT,
    whole       BOOLEAN NOT NULL DEFAULT false,
    cleared     BOOLEAN NOT NULL DEFAULT false,
    created_at  TIMESTAMPTZ NOT NULL,
    finished_at TIMESTAMPTZ
);

CREATE INDEX hosting_backup_return_of ON hosting_backup_return (server_id, database, created_at DESC);

ALTER TABLE hosting_backup_database
    ADD COLUMN shape JSONB;
