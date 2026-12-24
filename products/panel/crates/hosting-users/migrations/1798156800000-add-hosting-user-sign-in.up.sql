ALTER TABLE hosting_user ADD COLUMN principal_id TEXT UNIQUE REFERENCES keel_principal(id) ON DELETE SET NULL;
ALTER TABLE hosting_user ADD COLUMN full_name TEXT;
ALTER TABLE hosting_user ADD COLUMN comment TEXT;
