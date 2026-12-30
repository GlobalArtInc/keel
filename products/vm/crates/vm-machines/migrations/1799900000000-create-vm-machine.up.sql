CREATE TABLE vm_machine (
    id             TEXT PRIMARY KEY,
    instance       TEXT NOT NULL,
    account_id     TEXT NOT NULL,
    name           TEXT NOT NULL,
    cluster_id     TEXT NOT NULL REFERENCES vm_node_cluster(id) ON DELETE RESTRICT,
    node_id        TEXT NOT NULL REFERENCES vm_node(id) ON DELETE RESTRICT,
    image_id       TEXT REFERENCES vm_image(id) ON DELETE SET NULL,
    image_name     TEXT,
    epoch          BIGINT NOT NULL DEFAULT 0 CHECK (epoch >= 0),
    spec_rev       BIGINT NOT NULL DEFAULT 0 CHECK (spec_rev >= 0),
    vcpu           INTEGER NOT NULL CHECK (vcpu > 0),
    memory_mib     BIGINT NOT NULL CHECK (memory_mib > 0),
    cpu_level      TEXT NOT NULL CHECK (cpu_level IN ('x86-64-v2', 'x86-64-v3', 'x86-64-v4')),
    firmware       TEXT NOT NULL CHECK (firmware IN ('bios', 'uefi')),
    machine_type   TEXT,
    snapshot_max   INTEGER CHECK (snapshot_max >= 0),
    want           TEXT NOT NULL CHECK (want IN ('running', 'stopped', 'deleted')),
    state          TEXT NOT NULL
                   CHECK (state IN ('creating', 'running', 'stopped', 'paused', 'moving', 'error', 'unknown')),
    seen_rev       BIGINT,
    seen_epoch     BIGINT,
    restart_needed BOOLEAN NOT NULL DEFAULT FALSE,
    protected      BOOLEAN NOT NULL DEFAULT FALSE,
    hold           BOOLEAN NOT NULL DEFAULT FALSE,
    created_at     TIMESTAMPTZ NOT NULL,
    deleted_at     TIMESTAMPTZ,
    gone           BOOLEAN NOT NULL GENERATED ALWAYS AS (deleted_at IS NOT NULL) STORED,
    UNIQUE (id, gone)
);
CREATE INDEX vm_machine_account_id ON vm_machine (account_id);
CREATE INDEX vm_machine_cluster_id ON vm_machine (cluster_id);
CREATE INDEX vm_machine_node_id ON vm_machine (node_id);
CREATE INDEX vm_machine_image_id ON vm_machine (image_id);

CREATE TABLE vm_disk (
    id          TEXT PRIMARY KEY,
    machine_id  TEXT NOT NULL REFERENCES vm_machine(id) ON DELETE CASCADE,
    storage_id  TEXT NOT NULL REFERENCES vm_node_storage(id) ON DELETE RESTRICT,
    position    INTEGER NOT NULL CHECK (position BETWEEN 0 AND 15),
    size_mib    BIGINT NOT NULL CHECK (size_mib > 0),
    written_mib BIGINT CHECK (written_mib >= 0),
    measured_at TIMESTAMPTZ,
    created_at  TIMESTAMPTZ NOT NULL,
    UNIQUE (machine_id, position)
);
CREATE INDEX vm_disk_storage_id ON vm_disk (storage_id);

CREATE TABLE vm_interface (
    id         TEXT PRIMARY KEY,
    machine_id TEXT NOT NULL,
    network_id TEXT NOT NULL REFERENCES vm_network(id) ON DELETE RESTRICT,
    position   INTEGER NOT NULL CHECK (position BETWEEN 0 AND 15),
    mac        TEXT NOT NULL CHECK (mac ~ '^[0-9a-f]{2}(:[0-9a-f]{2}){5}$'),
    created_at TIMESTAMPTZ NOT NULL,
    gone       BOOLEAN NOT NULL DEFAULT FALSE,
    UNIQUE (machine_id, position),
    FOREIGN KEY (machine_id, gone) REFERENCES vm_machine(id, gone) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE UNIQUE INDEX vm_interface_mac ON vm_interface (mac) WHERE NOT gone;
CREATE INDEX vm_interface_network_id ON vm_interface (network_id);

CREATE TABLE vm_interface_address (
    address_id   TEXT PRIMARY KEY REFERENCES vm_address(id) ON DELETE RESTRICT,
    interface_id TEXT NOT NULL REFERENCES vm_interface(id) ON DELETE CASCADE,
    position     INTEGER NOT NULL CHECK (position BETWEEN 0 AND 31),
    ip           TEXT NOT NULL,
    UNIQUE (interface_id, position)
);

CREATE TABLE vm_operation (
    id               TEXT PRIMARY KEY,
    machine_id       TEXT NOT NULL REFERENCES vm_machine(id) ON DELETE CASCADE,
    account_id       TEXT NOT NULL,
    node_id          TEXT REFERENCES vm_node(id) ON DELETE SET NULL,
    kind             TEXT NOT NULL
                     CHECK (kind IN ('create', 'start', 'shutdown', 'restart', 'stop', 'resume', 'edit', 'grow',
                                     'reinstall', 'delete', 'move', 'snapshot', 'revert', 'snapshot_delete',
                                     'restore', 'recover')),
    step             TEXT,
    numbers          JSONB NOT NULL DEFAULT '{}',
    state            TEXT NOT NULL
                     CHECK (state IN ('waiting', 'running', 'interrupted', 'done', 'failed', 'cancelled')),
    cancel_requested BOOLEAN NOT NULL DEFAULT FALSE,
    power_off        BOOLEAN NOT NULL DEFAULT FALSE,
    task_id          TEXT,
    principal        TEXT,
    created_at       TIMESTAMPTZ NOT NULL,
    ended_at         TIMESTAMPTZ,
    error            TEXT,
    CHECK ((state IN ('waiting', 'running', 'interrupted')) = (ended_at IS NULL))
);
CREATE UNIQUE INDEX vm_operation_open ON vm_operation (machine_id) WHERE ended_at IS NULL;
CREATE INDEX vm_operation_machine_id ON vm_operation (machine_id, created_at);
CREATE INDEX vm_operation_account_id ON vm_operation (account_id);
CREATE INDEX vm_operation_node_id ON vm_operation (node_id);

CREATE TABLE vm_machine_event (
    id           TEXT PRIMARY KEY,
    machine_id   TEXT NOT NULL REFERENCES vm_machine(id) ON DELETE CASCADE,
    account_id   TEXT NOT NULL,
    kind         TEXT NOT NULL,
    reason       TEXT,
    operation_id TEXT REFERENCES vm_operation(id) ON DELETE SET NULL,
    principal    TEXT,
    node_id      TEXT REFERENCES vm_node(id) ON DELETE SET NULL,
    created_at   TIMESTAMPTZ NOT NULL
);
CREATE INDEX vm_machine_event_machine_id ON vm_machine_event (machine_id, created_at);
CREATE INDEX vm_machine_event_account_id ON vm_machine_event (account_id);
CREATE INDEX vm_machine_event_operation_id ON vm_machine_event (operation_id);
CREATE INDEX vm_machine_event_node_id ON vm_machine_event (node_id);

CREATE TABLE vm_machine_secret (
    machine_id TEXT PRIMARY KEY REFERENCES vm_machine(id) ON DELETE CASCADE,
    sealed     TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE vm_trash (
    id          TEXT PRIMARY KEY,
    machine_id  TEXT NOT NULL,
    account_id  TEXT NOT NULL,
    node_id     TEXT NOT NULL,
    storage_id  TEXT NOT NULL,
    written_mib BIGINT NOT NULL CHECK (written_mib >= 0),
    until       TIMESTAMPTZ NOT NULL
);
CREATE INDEX vm_trash_account_id ON vm_trash (account_id, until);
