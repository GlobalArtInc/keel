CREATE TABLE vm_image (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    family       TEXT NOT NULL,
    version      TEXT,
    arch         TEXT NOT NULL CHECK (arch IN ('x86_64', 'aarch64')),
    catalog      TEXT,
    url          TEXT NOT NULL,
    digest       TEXT CHECK (digest ~ '^([0-9a-f]{64}|[0-9a-f]{128})$'),
    format       TEXT NOT NULL DEFAULT 'qcow2' CHECK (format IN ('qcow2')),
    min_disk_mib BIGINT NOT NULL CHECK (min_disk_mib > 0),
    login        TEXT NOT NULL,
    firmware     TEXT NOT NULL CHECK (firmware IN ('bios', 'uefi')),
    audience     TEXT NOT NULL CHECK (audience IN ('everyone', 'accounts', 'admins')),
    state        TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'deleting')),
    created_at   TIMESTAMPTZ NOT NULL,
    updated_at   TIMESTAMPTZ NOT NULL,
    CHECK (catalog IS NOT NULL OR digest IS NOT NULL)
);
CREATE UNIQUE INDEX vm_image_name ON vm_image (name, arch) WHERE state = 'active';

CREATE TABLE vm_image_account (
    image_id   TEXT NOT NULL REFERENCES vm_image(id) ON DELETE CASCADE,
    account_id TEXT NOT NULL REFERENCES keel_account(id) ON DELETE CASCADE,
    PRIMARY KEY (image_id, account_id)
);
CREATE INDEX vm_image_account_account_id ON vm_image_account (account_id);

CREATE TABLE vm_image_copy (
    image_id   TEXT NOT NULL REFERENCES vm_image(id) ON DELETE RESTRICT,
    node_id    TEXT NOT NULL REFERENCES vm_node(id) ON DELETE RESTRICT,
    storage_id TEXT NOT NULL REFERENCES vm_node_storage(id) ON DELETE RESTRICT,
    digest     TEXT CHECK (digest ~ '^([0-9a-f]{64}|[0-9a-f]{128})$'),
    state      TEXT NOT NULL
               CHECK (state IN ('waiting', 'fetching', 'checking', 'converting', 'ready', 'failed', 'dropping')),
    numbers    JSONB NOT NULL DEFAULT '{}',
    error      TEXT,
    seen_at    TIMESTAMPTZ,
    PRIMARY KEY (image_id, node_id, storage_id),
    CHECK (state <> 'ready' OR digest IS NOT NULL)
);
CREATE INDEX vm_image_copy_node_id ON vm_image_copy (node_id);
CREATE INDEX vm_image_copy_storage_id ON vm_image_copy (storage_id);
