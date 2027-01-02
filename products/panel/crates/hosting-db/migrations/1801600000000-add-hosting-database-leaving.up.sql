ALTER TABLE hosting_database ADD COLUMN leaving BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE hosting_database_user ADD COLUMN leaving BOOLEAN NOT NULL DEFAULT false;
UPDATE hosting_database SET leaving = true WHERE state = 'pending' AND error = 'hosting.database.error.dropping';
UPDATE hosting_database_user SET leaving = true WHERE state = 'pending' AND error = 'hosting.database.error.dropping';
