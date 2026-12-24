CREATE TABLE update_check (
    id         TEXT PRIMARY KEY,
    status     JSONB NOT NULL,
    checked_at TIMESTAMPTZ NOT NULL
);
