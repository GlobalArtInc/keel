ALTER TABLE hosting_database_server
    ADD COLUMN cluster TEXT,
    ADD COLUMN socket TEXT,
    ADD CONSTRAINT hosting_database_server_socket CHECK ((cluster IS NULL) = (socket IS NULL));

CREATE UNIQUE INDEX hosting_database_server_cluster ON hosting_database_server ((cluster IS NOT NULL)) WHERE cluster IS NOT NULL;
