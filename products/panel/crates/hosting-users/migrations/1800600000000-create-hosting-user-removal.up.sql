CREATE TABLE hosting_user_removal (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    uid        BIGINT,
    home       TEXT,
    locked     BOOLEAN NOT NULL,
    confirmed  BOOLEAN NOT NULL DEFAULT false,
    error      TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);
