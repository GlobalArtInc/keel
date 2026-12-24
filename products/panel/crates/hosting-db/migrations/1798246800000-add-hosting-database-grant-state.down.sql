ALTER TABLE hosting_database_user DROP COLUMN detail;
ALTER TABLE hosting_database DROP COLUMN detail;

ALTER TABLE hosting_database_grant
    DROP COLUMN detail,
    DROP COLUMN error,
    DROP COLUMN state;
