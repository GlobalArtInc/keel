CREATE TABLE containers_stack (
    id             TEXT PRIMARY KEY,
    server_id      TEXT NOT NULL REFERENCES containers_server(id) ON DELETE CASCADE,
    name           TEXT NOT NULL,
    file           TEXT NOT NULL,
    applied_sealed TEXT,
    state          TEXT NOT NULL CHECK (state IN ('draft', 'running', 'partial', 'stopped', 'error')),
    error          TEXT,
    revision       BIGINT NOT NULL DEFAULT 1,
    created_at     TIMESTAMPTZ NOT NULL,
    updated_at     TIMESTAMPTZ NOT NULL,
    UNIQUE (server_id, name)
);

CREATE TABLE containers_stack_variable (
    id       TEXT PRIMARY KEY,
    stack_id TEXT NOT NULL REFERENCES containers_stack(id) ON DELETE CASCADE,
    name     TEXT NOT NULL,
    value    TEXT,
    sealed   TEXT,
    CHECK ((value IS NULL) <> (sealed IS NULL)),
    UNIQUE (stack_id, name)
);

CREATE TABLE containers_stack_file (
    id       TEXT PRIMARY KEY,
    stack_id TEXT NOT NULL REFERENCES containers_stack(id) ON DELETE CASCADE,
    name     TEXT NOT NULL,
    content  BYTEA NOT NULL,
    size     BIGINT NOT NULL,
    mark     TEXT,
    secret   BOOLEAN NOT NULL,
    UNIQUE (stack_id, name)
);
