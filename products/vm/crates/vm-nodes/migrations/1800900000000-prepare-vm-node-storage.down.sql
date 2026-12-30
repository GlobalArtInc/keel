ALTER TABLE vm_node_storage_state
    DROP COLUMN error_detail,
    DROP COLUMN error,
    DROP COLUMN tried_boot;
ALTER TABLE vm_node_storage
    DROP COLUMN deleting;
