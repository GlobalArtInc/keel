ALTER TABLE hosting_database_grant
    ADD COLUMN state  TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('pending', 'active', 'error')),
    ADD COLUMN error  TEXT,
    ADD COLUMN detail TEXT;

ALTER TABLE hosting_database ADD COLUMN detail TEXT;
ALTER TABLE hosting_database_user ADD COLUMN detail TEXT;
