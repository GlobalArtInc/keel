CREATE TABLE hosting_database_server (
    id                 TEXT PRIMARY KEY,
    name               TEXT NOT NULL UNIQUE,
    kind               TEXT NOT NULL CHECK (kind IN ('mariadb', 'postgresql')),
    via                TEXT NOT NULL CHECK (via IN ('agent', 'network')),
    host               TEXT,
    port               INTEGER CHECK (port BETWEEN 1 AND 65535),
    login              TEXT,
    password_enc       TEXT,
    maintenance_db     TEXT,
    tls                TEXT CHECK (tls IN ('verify', 'off')),
    ca_pem             TEXT,
    default_hosts      TEXT[] NOT NULL DEFAULT '{}',
    identity           TEXT,
    version            TEXT,
    superuser          BOOLEAN NOT NULL DEFAULT false,
    rights_missing     TEXT[] NOT NULL DEFAULT '{}',
    public_schema_open BOOLEAN NOT NULL DEFAULT false,
    state              TEXT NOT NULL CHECK (state IN ('connected', 'error')),
    error              TEXT,
    detail             TEXT,
    checked_at         TIMESTAMPTZ,
    created_at         TIMESTAMPTZ NOT NULL,
    updated_at         TIMESTAMPTZ NOT NULL,
    CHECK (via = 'agent' OR (host IS NOT NULL AND port IS NOT NULL AND login IS NOT NULL AND password_enc IS NOT NULL AND tls IS NOT NULL))
);

CREATE UNIQUE INDEX hosting_database_server_identity ON hosting_database_server (kind, identity) WHERE identity IS NOT NULL;

INSERT INTO hosting_database_server (id, name, kind, via, state, created_at, updated_at)
VALUES ('local', 'This server', 'mariadb', 'agent', 'connected', now(), now());

ALTER TABLE hosting_database
    ADD COLUMN server_id  TEXT NOT NULL DEFAULT 'local' REFERENCES hosting_database_server(id) ON DELETE RESTRICT,
    ADD COLUMN owner_role TEXT,
    ADD COLUMN encoding   TEXT,
    ADD COLUMN size_bytes BIGINT,
    ADD COLUMN size_at    TIMESTAMPTZ,
    ADD COLUMN origin     TEXT NOT NULL DEFAULT 'created' CHECK (origin IN ('created', 'adopted')),
    ADD CONSTRAINT hosting_database_server_name UNIQUE (server_id, name);

ALTER TABLE hosting_database_user
    ADD COLUMN server_id TEXT NOT NULL DEFAULT 'local' REFERENCES hosting_database_server(id) ON DELETE RESTRICT,
    ADD COLUMN hosts     TEXT[] NOT NULL DEFAULT '{localhost}',
    ADD COLUMN origin    TEXT NOT NULL DEFAULT 'created' CHECK (origin IN ('created', 'adopted')),
    ADD CONSTRAINT hosting_database_user_server_name UNIQUE (server_id, name);

ALTER TABLE hosting_database_grant
    ADD COLUMN can_read   BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN can_write  BOOLEAN NOT NULL DEFAULT true,
    ADD COLUMN can_change BOOLEAN NOT NULL DEFAULT true;
