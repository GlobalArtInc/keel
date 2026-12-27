CREATE TABLE backup_storage (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    endpoint      TEXT NOT NULL,
    bucket        TEXT NOT NULL,
    prefix        TEXT NOT NULL,
    region        TEXT NOT NULL,
    style         TEXT,
    storage_class TEXT,
    access_key    TEXT NOT NULL,
    secret_sealed TEXT NOT NULL,
    limit_bytes   BIGINT,
    state         TEXT NOT NULL,
    error         TEXT,
    checked_at    TIMESTAMPTZ NOT NULL,
    created_at    TIMESTAMPTZ NOT NULL,
    updated_at    TIMESTAMPTZ NOT NULL,
    CHECK (style IN ('path', 'host')),
    CHECK (limit_bytes > 0),
    CHECK (state IN ('works', 'down', 'full'))
);
CREATE UNIQUE INDEX backup_storage_name ON backup_storage (lower(name));
