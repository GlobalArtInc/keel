CREATE TABLE auth_passkey (
    id              TEXT PRIMARY KEY,
    principal_id    TEXT NOT NULL REFERENCES keel_principal(id) ON DELETE RESTRICT,
    credential_id   TEXT NOT NULL UNIQUE,
    algorithm       TEXT NOT NULL CHECK (algorithm IN ('ES256', 'RS256')),
    public_key      TEXT NOT NULL,
    sign_count      BIGINT NOT NULL,
    backup_eligible BOOLEAN NOT NULL,
    rp_id           TEXT NOT NULL,
    name            TEXT NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL
);
CREATE INDEX auth_passkey_principal_id ON auth_passkey (principal_id);
