CREATE TABLE backup_schedule (
    id            TEXT PRIMARY KEY,
    enabled       BOOLEAN NOT NULL,
    schedule      TEXT NOT NULL,
    customer_data BOOLEAN NOT NULL,
    keep_local    INTEGER NOT NULL,
    storage_id    TEXT REFERENCES backup_storage (id) ON DELETE SET NULL,
    keep_remote   INTEGER NOT NULL,
    next_at       TIMESTAMPTZ,
    last_at       TIMESTAMPTZ,
    error         TEXT,
    error_params  JSONB,
    created_at    TIMESTAMPTZ NOT NULL,
    updated_at    TIMESTAMPTZ NOT NULL,
    CHECK (id = 'panel'),
    CHECK (keep_local >= 0 AND keep_remote >= 0)
);
CREATE TABLE backup_archive (
    id            TEXT PRIMARY KEY,
    file          TEXT NOT NULL UNIQUE,
    bytes         BIGINT NOT NULL,
    digest        TEXT NOT NULL,
    secret_key    BOOLEAN NOT NULL,
    customer_data BOOLEAN NOT NULL,
    storage_id    TEXT REFERENCES backup_storage (id) ON DELETE SET NULL,
    keep_remote   INTEGER,
    unsent        TEXT,
    details       JSONB NOT NULL,
    created_at    TIMESTAMPTZ NOT NULL,
    updated_at    TIMESTAMPTZ NOT NULL,
    CHECK (bytes >= 0)
);
CREATE INDEX backup_archive_storage ON backup_archive (storage_id);
