CREATE TABLE vm_network (
    id         TEXT PRIMARY KEY,
    cluster_id TEXT NOT NULL REFERENCES vm_node_cluster(id) ON DELETE RESTRICT,
    name       TEXT NOT NULL,
    bridge     TEXT NOT NULL,
    vlan       INTEGER CHECK (vlan BETWEEN 1 AND 4094),
    audience   TEXT NOT NULL CHECK (audience IN ('everyone', 'accounts', 'admins')),
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (cluster_id, name),
    UNIQUE NULLS NOT DISTINCT (cluster_id, bridge, vlan)
);

CREATE TABLE vm_network_account (
    network_id TEXT NOT NULL REFERENCES vm_network(id) ON DELETE CASCADE,
    account_id TEXT NOT NULL REFERENCES keel_account(id) ON DELETE CASCADE,
    PRIMARY KEY (network_id, account_id)
);
CREATE INDEX vm_network_account_account_id ON vm_network_account (account_id);
