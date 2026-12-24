CREATE TABLE dns_secondary_invite (
    id         TEXT PRIMARY KEY,
    code_id    TEXT NOT NULL UNIQUE,
    expires_at TIMESTAMPTZ NOT NULL,
    created_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    used_by    TEXT UNIQUE,
    error      TEXT
);
