ALTER TABLE vm_node_storage
    ADD COLUMN deleting BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE vm_node_storage_state
    ADD COLUMN tried_boot   TEXT,
    ADD COLUMN error        TEXT,
    ADD COLUMN error_detail TEXT;
