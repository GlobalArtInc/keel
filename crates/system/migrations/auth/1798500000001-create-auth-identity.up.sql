CREATE TABLE auth_identity (
    id           TEXT PRIMARY KEY,
    method_id    TEXT NOT NULL REFERENCES auth_method(id) ON DELETE RESTRICT,
    principal_id TEXT NOT NULL REFERENCES keel_principal(id) ON DELETE RESTRICT,
    issuer       TEXT NOT NULL,
    subject      TEXT NOT NULL,
    label        TEXT,
    created_at   TIMESTAMPTZ NOT NULL,
    UNIQUE (method_id, issuer, subject),
    UNIQUE (method_id, principal_id)
);
CREATE INDEX auth_identity_principal_id ON auth_identity (principal_id);
