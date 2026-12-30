CREATE TABLE vm_node_storage_prepared (
    node_id TEXT NOT NULL REFERENCES vm_node(id) ON DELETE CASCADE,
    name    TEXT NOT NULL,
    PRIMARY KEY (node_id, name)
);
INSERT INTO vm_node_storage_prepared (node_id, name)
SELECT node.id, room.key
FROM vm_node node
JOIN jsonb_each(node.measured -> 'storages') room ON (room.value ->> 'prepared')::boolean;
