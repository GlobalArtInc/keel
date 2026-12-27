CREATE TABLE containers_server (
    id                 TEXT PRIMARY KEY,
    name               TEXT NOT NULL UNIQUE,
    node               TEXT UNIQUE,
    address            TEXT NOT NULL DEFAULT '',
    engine             TEXT CHECK (engine IN ('docker', 'podman')),
    engine_version     TEXT,
    shared_ids         BOOLEAN,
    state              TEXT NOT NULL CHECK (state IN ('new', 'connected', 'silent', 'no_engine', 'error')),
    error              TEXT,
    cores              INTEGER,
    cpu                REAL,
    memory_total       BIGINT,
    memory_used        BIGINT,
    disk_total         BIGINT,
    disk_used          BIGINT,
    images_size        BIGINT,
    containers_total   INTEGER NOT NULL DEFAULT 0,
    containers_running INTEGER NOT NULL DEFAULT 0,
    seen_at            TIMESTAMPTZ,
    created_at         TIMESTAMPTZ NOT NULL,
    updated_at         TIMESTAMPTZ NOT NULL
);

CREATE UNIQUE INDEX containers_server_panel ON containers_server ((node IS NULL)) WHERE node IS NULL;
