ALTER TABLE hosting_database_grant
    DROP COLUMN can_change,
    DROP COLUMN can_write,
    DROP COLUMN can_read;

ALTER TABLE hosting_database_user
    DROP CONSTRAINT hosting_database_user_server_name,
    DROP COLUMN origin,
    DROP COLUMN hosts,
    DROP COLUMN server_id;

ALTER TABLE hosting_database
    DROP CONSTRAINT hosting_database_server_name,
    DROP COLUMN origin,
    DROP COLUMN size_at,
    DROP COLUMN size_bytes,
    DROP COLUMN encoding,
    DROP COLUMN owner_role,
    DROP COLUMN server_id;

DROP TABLE hosting_database_server;
