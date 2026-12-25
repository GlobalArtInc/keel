ALTER TABLE containers_container ADD COLUMN running BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE containers_container ADD COLUMN number BIGINT;

CREATE TABLE containers_operation (
    id         TEXT PRIMARY KEY,
    server_id  TEXT NOT NULL REFERENCES containers_server(id) ON DELETE CASCADE,
    function   TEXT NOT NULL,
    name       TEXT NOT NULL,
    op         TEXT NOT NULL,
    args       JSONB NOT NULL,
    state      TEXT NOT NULL CHECK (state IN ('waiting', 'sent', 'done', 'failed', 'lost', 'cancelled')),
    error      TEXT,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX containers_operation_created ON containers_operation (created_at);
