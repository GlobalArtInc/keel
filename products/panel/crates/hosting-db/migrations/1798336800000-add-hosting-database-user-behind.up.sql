ALTER TABLE hosting_database_user ADD COLUMN behind BOOLEAN NOT NULL DEFAULT FALSE;

UPDATE hosting_database_user SET behind = TRUE WHERE state = 'suspended';
