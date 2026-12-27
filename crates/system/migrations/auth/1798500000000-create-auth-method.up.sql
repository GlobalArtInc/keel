CREATE TABLE auth_method (
    id             TEXT PRIMARY KEY,
    kind           TEXT NOT NULL,
    name           TEXT,
    enabled        BOOLEAN NOT NULL,
    revision       BIGSERIAL NOT NULL,
    issuer         TEXT,
    tenant         TEXT,
    client_id      TEXT,
    secret         TEXT,
    team_id        TEXT,
    key_id         TEXT,
    group_name     TEXT,
    create_login   BOOLEAN NOT NULL DEFAULT false,
    new_account_id TEXT REFERENCES keel_account(id) ON DELETE RESTRICT,
    new_level      TEXT,
    trust_factor   BOOLEAN NOT NULL DEFAULT false,
    created_at     TIMESTAMPTZ NOT NULL,
    updated_at     TIMESTAMPTZ NOT NULL,
    CHECK (kind IN ('password', 'passkey', 'google', 'microsoft', 'apple', 'facebook', 'github', 'gitlab', 'oidc')),
    CHECK ((kind = 'oidc') = (name IS NOT NULL)),
    CHECK (CASE WHEN kind = 'oidc' THEN id ~ '^[0-9a-hjkmnp-tv-z]{26}$' ELSE id = kind AND group_name IS NULL END),
    CHECK (kind <> 'password' OR enabled),
    CHECK (new_level IS NULL OR new_level IN ('user', 'reseller', 'admin')),
    CHECK (NOT create_login OR (group_name IS NOT NULL AND new_account_id IS NOT NULL AND new_level IS NOT NULL))
);
CREATE UNIQUE INDEX auth_method_name ON auth_method (lower(name));
INSERT INTO auth_method (id, kind, enabled, created_at, updated_at)
VALUES ('password', 'password', true, now(), now()), ('passkey', 'passkey', false, now(), now());
