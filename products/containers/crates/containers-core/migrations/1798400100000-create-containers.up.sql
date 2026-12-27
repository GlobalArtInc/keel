CREATE TABLE containers_container (
    id           TEXT PRIMARY KEY,
    server_id    TEXT NOT NULL REFERENCES containers_server(id) ON DELETE CASCADE,
    engine_id    TEXT,
    name         TEXT NOT NULL,
    project      TEXT,
    service      TEXT,
    image        TEXT NOT NULL,
    digest       TEXT,
    kind         TEXT NOT NULL CHECK (kind IN ('own', 'foreign', 'violator')),
    shared_ids   BOOLEAN NOT NULL,
    reasons      JSONB NOT NULL DEFAULT '[]'::jsonb,
    status       TEXT NOT NULL CHECK (status IN ('created', 'running', 'restarting', 'paused', 'stopped', 'failed', 'violates', 'unknown')),
    health       TEXT CHECK (health IN ('starting', 'healthy', 'unhealthy')),
    exit_code    INTEGER,
    want         TEXT CHECK (want IN ('running', 'stopped')),
    spec         JSONB,
    cpu          REAL,
    memory_used  BIGINT,
    memory_limit BIGINT,
    ports        JSONB NOT NULL DEFAULT '[]'::jsonb,
    address      TEXT,
    update_tag   TEXT,
    started_at   TIMESTAMPTZ,
    seen_at      TIMESTAMPTZ,
    created_at   TIMESTAMPTZ NOT NULL,
    updated_at   TIMESTAMPTZ NOT NULL,
    UNIQUE (server_id, name)
);

CREATE TABLE containers_image (
    id         TEXT PRIMARY KEY,
    server_id  TEXT NOT NULL REFERENCES containers_server(id) ON DELETE CASCADE,
    engine_id  TEXT NOT NULL,
    repository TEXT NOT NULL,
    tag        TEXT,
    digest     TEXT,
    size       BIGINT NOT NULL,
    state      TEXT NOT NULL CHECK (state IN ('used', 'unused', 'ready', 'kept')),
    used_by    JSONB NOT NULL DEFAULT '[]'::jsonb,
    update_tag TEXT,
    seen_at    TIMESTAMPTZ NOT NULL,
    UNIQUE NULLS NOT DISTINCT (server_id, engine_id, repository, tag)
);

CREATE TABLE containers_volume (
    id        TEXT PRIMARY KEY,
    server_id TEXT NOT NULL REFERENCES containers_server(id) ON DELETE CASCADE,
    name      TEXT NOT NULL,
    driver    TEXT NOT NULL,
    size      BIGINT,
    own       BOOLEAN NOT NULL,
    used_by   JSONB NOT NULL DEFAULT '[]'::jsonb,
    seen_at   TIMESTAMPTZ NOT NULL,
    UNIQUE (server_id, name)
);

CREATE TABLE containers_network (
    id        TEXT PRIMARY KEY,
    server_id TEXT NOT NULL REFERENCES containers_server(id) ON DELETE CASCADE,
    engine_id TEXT NOT NULL,
    name      TEXT NOT NULL,
    driver    TEXT NOT NULL,
    subnet    TEXT,
    own       BOOLEAN NOT NULL,
    used_by   JSONB NOT NULL DEFAULT '[]'::jsonb,
    seen_at   TIMESTAMPTZ NOT NULL,
    UNIQUE (server_id, engine_id)
);

CREATE TABLE containers_registry (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    host            TEXT NOT NULL UNIQUE,
    login           TEXT,
    password_sealed TEXT,
    checked_at      TIMESTAMPTZ,
    error           TEXT,
    created_at      TIMESTAMPTZ NOT NULL,
    updated_at      TIMESTAMPTZ NOT NULL
);
