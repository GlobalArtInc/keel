CREATE TABLE dns_primary (
    id            TEXT PRIMARY KEY,
    label         TEXT NOT NULL,
    peer_id       TEXT UNIQUE,
    addresses     TEXT[] NOT NULL CHECK (cardinality(addresses) BETWEEN 1 AND 8),
    key_name      TEXT UNIQUE,
    key_algorithm TEXT CHECK (key_algorithm IN ('hmac-sha256', 'hmac-sha512')),
    key_enc       TEXT,
    digest        TEXT,
    synced_at     TIMESTAMPTZ,
    failed_at     TIMESTAMPTZ,
    error         TEXT,
    error_params  JSONB,
    created_at    TIMESTAMPTZ NOT NULL,
    updated_at    TIMESTAMPTZ NOT NULL,
    CHECK ((key_name IS NULL) = (key_enc IS NULL) AND (key_name IS NULL) = (key_algorithm IS NULL))
);

CREATE TABLE dns_replica (
    id           TEXT PRIMARY KEY,
    primary_id   TEXT NOT NULL REFERENCES dns_primary(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    serial       BIGINT,
    loaded       BIGINT,
    behind_since TIMESTAMPTZ,
    state        TEXT NOT NULL CHECK (state IN ('pending', 'active', 'held', 'error')),
    error        TEXT,
    created_at   TIMESTAMPTZ NOT NULL,
    updated_at   TIMESTAMPTZ NOT NULL,
    UNIQUE (primary_id, name)
);

CREATE UNIQUE INDEX dns_replica_name ON dns_replica (name) WHERE state <> 'held';
