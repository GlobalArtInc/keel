ALTER TABLE hosting_database_server
    DROP CONSTRAINT hosting_database_server_socket,
    DROP COLUMN socket,
    DROP COLUMN cluster;
