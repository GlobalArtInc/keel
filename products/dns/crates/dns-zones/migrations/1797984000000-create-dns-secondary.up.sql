CREATE TABLE dns_secondary (
    id         TEXT PRIMARY KEY,
    peer_id    TEXT NOT NULL UNIQUE,
    nameserver TEXT NOT NULL,
    addresses  TEXT[] NOT NULL CHECK (cardinality(addresses) BETWEEN 1 AND 8),
    key_enc    TEXT NOT NULL,
    state      TEXT NOT NULL CHECK (state IN ('active', 'removing')),
    seen_at    TIMESTAMPTZ,
    behind     TEXT[] NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
