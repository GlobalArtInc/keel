CREATE TABLE vm_node_cluster (
    id                 TEXT PRIMARY KEY,
    name               TEXT NOT NULL UNIQUE,
    cpu_level          TEXT NOT NULL DEFAULT 'x86-64-v2'
                       CHECK (cpu_level IN ('x86-64-v2', 'x86-64-v3', 'x86-64-v4')),
    reserve_memory_mib BIGINT NOT NULL DEFAULT 4096 CHECK (reserve_memory_mib >= 0),
    created_at         TIMESTAMPTZ NOT NULL,
    updated_at         TIMESTAMPTZ NOT NULL
);

CREATE TABLE vm_node (
    id          TEXT PRIMARY KEY,
    cluster_id  TEXT NOT NULL REFERENCES vm_node_cluster(id) ON DELETE RESTRICT,
    name        TEXT NOT NULL UNIQUE,
    state       TEXT NOT NULL DEFAULT 'unknown' CHECK (state IN ('unknown', 'online', 'unreachable')),
    maintenance BOOLEAN NOT NULL DEFAULT FALSE,
    boot_id     TEXT,
    probe       JSONB,
    seen_at     TIMESTAMPTZ,
    created_at  TIMESTAMPTZ NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL
);

CREATE TABLE vm_node_storage (
    id         TEXT PRIMARY KEY,
    cluster_id TEXT NOT NULL REFERENCES vm_node_cluster(id) ON DELETE RESTRICT,
    name       TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    UNIQUE (cluster_id, name)
);

CREATE TABLE vm_node_storage_state (
    storage_id TEXT NOT NULL REFERENCES vm_node_storage(id) ON DELETE CASCADE,
    node_id    TEXT NOT NULL REFERENCES vm_node(id) ON DELETE CASCADE,
    total_mib  BIGINT NOT NULL,
    free_mib   BIGINT NOT NULL,
    clones     BOOLEAN NOT NULL,
    seen_at    TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (storage_id, node_id)
);

INSERT INTO vm_node_cluster (id, name, created_at, updated_at)
VALUES ('00000000000000000000000001', 'main', now(), now());
INSERT INTO vm_node (id, cluster_id, name, created_at, updated_at)
VALUES ('00000000000000000000000001', '00000000000000000000000001', 'node-1', now(), now());
