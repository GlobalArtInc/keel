CREATE TABLE containers_publication (
    id           TEXT PRIMARY KEY,
    server_id    TEXT NOT NULL REFERENCES containers_server(id) ON DELETE CASCADE,
    container    TEXT,
    container_id TEXT,
    stack_id     TEXT,
    service      TEXT,
    port         INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    domain       TEXT NOT NULL,
    site_id      TEXT NOT NULL UNIQUE,
    account_id   TEXT NOT NULL,
    user_id      TEXT NOT NULL,
    target       TEXT NOT NULL,
    state        TEXT NOT NULL CHECK (state IN ('active', 'waiting', 'error', 'leaving')),
    reason       TEXT,
    gone_at      TIMESTAMPTZ CHECK (gone_at IS NULL OR state = 'leaving'),
    created_at   TIMESTAMPTZ NOT NULL,
    updated_at   TIMESTAMPTZ NOT NULL,
    CHECK ((container IS NOT NULL AND stack_id IS NULL AND service IS NULL)
        OR (container IS NULL AND stack_id IS NOT NULL AND service IS NOT NULL)),
    UNIQUE (server_id, container, port),
    UNIQUE (stack_id, service, port)
);

CREATE INDEX containers_publication_account ON containers_publication (account_id);
