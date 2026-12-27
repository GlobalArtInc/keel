ALTER TABLE hosting_backup_rule
    DROP COLUMN error_at,
    DROP COLUMN error_params,
    DROP COLUMN error,
    DROP COLUMN names,
    DROP COLUMN every;
DROP TABLE hosting_backup_database;
