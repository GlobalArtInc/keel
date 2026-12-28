CREATE TABLE cluster_state (
    id          SMALLINT PRIMARY KEY CHECK (id = 1),
    term        BIGINT NOT NULL,
    restored_at TIMESTAMPTZ,
    replaced_by BIGINT,
    settled     BOOLEAN NOT NULL DEFAULT false
);

CREATE TABLE cluster_authority (
    id          TEXT PRIMARY KEY,
    state       TEXT NOT NULL,
    certificate TEXT NOT NULL,
    key_enc     TEXT NOT NULL,
    fingerprint TEXT NOT NULL UNIQUE,
    created_at  TIMESTAMPTZ NOT NULL,
    retired_at  TIMESTAMPTZ
);

CREATE UNIQUE INDEX cluster_authority_current ON cluster_authority (state) WHERE state = 'current';

CREATE TABLE cluster_node (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    kind        TEXT NOT NULL,
    state       TEXT NOT NULL,
    mode        TEXT NOT NULL DEFAULT 'active',
    mode_until  TIMESTAMPTZ,
    mode_reason TEXT,
    mode_by     TEXT,
    mode_at     TIMESTAMPTZ,
    doubt       TEXT,
    doubt_at    TIMESTAMPTZ,
    created_at  TIMESTAMPTZ NOT NULL,
    created_by  TEXT,
    approved_at TIMESTAMPTZ,
    approved_by TEXT,
    revoked_at  TIMESTAMPTZ,
    revoked_by  TEXT,
    removed_at  TIMESTAMPTZ,
    removed_as  TEXT
);

CREATE UNIQUE INDEX cluster_node_name ON cluster_node (name) WHERE removed_at IS NULL;

CREATE UNIQUE INDEX cluster_node_local ON cluster_node (kind) WHERE kind = 'local' AND removed_at IS NULL;

CREATE TABLE cluster_admission (
    id          TEXT PRIMARY KEY,
    node_id     TEXT NOT NULL REFERENCES cluster_node (id) ON DELETE CASCADE,
    key_hash    TEXT UNIQUE,
    public_key  TEXT,
    fingerprint TEXT,
    facts_json  JSONB,
    addr        TEXT,
    products    TEXT[] NOT NULL,
    keep        BOOLEAN NOT NULL,
    expires_at  TIMESTAMPTZ NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL,
    created_by  TEXT,
    decided_at  TIMESTAMPTZ,
    decided_by  TEXT
);

CREATE TABLE cluster_certificate (
    fingerprint  TEXT PRIMARY KEY,
    node_id      TEXT NOT NULL REFERENCES cluster_node (id) ON DELETE CASCADE,
    authority_id TEXT NOT NULL REFERENCES cluster_authority (id),
    certificate  TEXT NOT NULL,
    not_after    TIMESTAMPTZ NOT NULL,
    issued_at    TIMESTAMPTZ NOT NULL,
    used_at      TIMESTAMPTZ,
    ended_at     TIMESTAMPTZ,
    ended_as     TEXT
);

CREATE TABLE cluster_link (
    node_id        TEXT PRIMARY KEY REFERENCES cluster_node (id) ON DELETE CASCADE,
    run            TEXT,
    boot_id        TEXT,
    revision       INTEGER,
    service        TEXT,
    agent          TEXT,
    agent_up       BOOLEAN NOT NULL DEFAULT false,
    facts_json     JSONB,
    addr           TEXT,
    clock_ms       BIGINT,
    session_issued BIGINT NOT NULL DEFAULT 0,
    session_proven BIGINT NOT NULL DEFAULT 0,
    connected_at   TIMESTAMPTZ,
    seen_at        TIMESTAMPTZ,
    lost_at        TIMESTAMPTZ,
    reason         TEXT
);
