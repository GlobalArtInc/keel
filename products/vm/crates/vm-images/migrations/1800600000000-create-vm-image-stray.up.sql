CREATE TABLE vm_image_stray (
    node_id    TEXT NOT NULL REFERENCES vm_node(id) ON DELETE CASCADE,
    storage_id TEXT NOT NULL REFERENCES vm_node_storage(id) ON DELETE CASCADE,
    digest     TEXT NOT NULL CHECK (digest ~ '^([0-9a-f]{64}|[0-9a-f]{128})$'),
    operation  TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (node_id, storage_id, digest)
);
CREATE INDEX vm_image_stray_storage_id ON vm_image_stray (storage_id);
