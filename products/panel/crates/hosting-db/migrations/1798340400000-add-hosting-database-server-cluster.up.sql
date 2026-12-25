ALTER TABLE hosting_database_server ADD COLUMN cluster TEXT;

CREATE UNIQUE INDEX hosting_database_server_cluster ON hosting_database_server ((cluster IS NOT NULL)) WHERE cluster IS NOT NULL;
