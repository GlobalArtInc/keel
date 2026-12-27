CREATE TABLE backup_storage_key (
    key_id          TEXT PRIMARY KEY,
    storage_id      TEXT NOT NULL REFERENCES backup_storage (id) ON DELETE CASCADE,
    identity_sealed TEXT NOT NULL,
    file            BYTEA NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL,
    retired_at      TIMESTAMPTZ
);
CREATE INDEX backup_storage_key_storage ON backup_storage_key (storage_id);
ALTER TABLE backup_storage
    ADD COLUMN encrypt BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN key_id TEXT,
    ADD CONSTRAINT backup_storage_encrypt CHECK (NOT encrypt OR key_id IS NOT NULL);
