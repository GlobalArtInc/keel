CREATE TABLE vm_address_pool (
    id         TEXT PRIMARY KEY,
    network_id TEXT NOT NULL REFERENCES vm_network(id) ON DELETE RESTRICT,
    subnet     TEXT NOT NULL,
    gateway    TEXT,
    kept_out   JSONB NOT NULL DEFAULT '[]',
    resolvers  JSONB NOT NULL DEFAULT '[]',
    audience   TEXT NOT NULL CHECK (audience IN ('everyone', 'accounts', 'admins')),
    rest_hours INTEGER NOT NULL DEFAULT 24 CHECK (rest_hours BETWEEN 1 AND 720),
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (network_id, subnet)
);

CREATE TABLE vm_address_pool_account (
    pool_id    TEXT NOT NULL REFERENCES vm_address_pool(id) ON DELETE CASCADE,
    account_id TEXT NOT NULL REFERENCES keel_account(id) ON DELETE CASCADE,
    PRIMARY KEY (pool_id, account_id)
);
CREATE INDEX vm_address_pool_account_account_id ON vm_address_pool_account (account_id);

CREATE TABLE vm_address (
    id         TEXT PRIMARY KEY,
    pool_id    TEXT NOT NULL REFERENCES vm_address_pool(id) ON DELETE RESTRICT,
    ip         TEXT NOT NULL,
    position   BIGINT NOT NULL CHECK (position >= 0),
    state      TEXT NOT NULL CHECK (state IN ('free', 'reserved', 'bound', 'resting', 'blocked')),
    account_id TEXT,
    ptr        TEXT,
    rest_until TIMESTAMPTZ,
    reason     TEXT,
    UNIQUE (pool_id, ip),
    UNIQUE (pool_id, position),
    CHECK ((state IN ('reserved', 'bound')) = (account_id IS NOT NULL)),
    CHECK ((state = 'resting') = (rest_until IS NOT NULL))
);
CREATE INDEX vm_address_account_id ON vm_address (account_id);
CREATE INDEX vm_address_rest_until ON vm_address (rest_until) WHERE state = 'resting';

CREATE TABLE vm_address_lease (
    id         TEXT PRIMARY KEY,
    address_id TEXT REFERENCES vm_address(id) ON DELETE SET NULL,
    ip         TEXT NOT NULL,
    subnet     TEXT NOT NULL,
    holder     TEXT NOT NULL,
    account_id TEXT NOT NULL,
    since      TIMESTAMPTZ NOT NULL,
    until      TIMESTAMPTZ,
    CHECK (until >= since),
    CHECK (address_id IS NOT NULL OR until IS NOT NULL)
);
CREATE UNIQUE INDEX vm_address_lease_open ON vm_address_lease (address_id) WHERE until IS NULL;
CREATE INDEX vm_address_lease_address_id ON vm_address_lease (address_id, since);
CREATE INDEX vm_address_lease_ip ON vm_address_lease (ip text_pattern_ops);
CREATE INDEX vm_address_lease_since ON vm_address_lease (since);
CREATE INDEX vm_address_lease_holder ON vm_address_lease (holder) WHERE until IS NULL;
CREATE INDEX vm_address_lease_account_id ON vm_address_lease (account_id);
