ALTER TABLE backup_storage
    DROP CONSTRAINT backup_storage_encrypt,
    DROP COLUMN key_id,
    DROP COLUMN encrypt;
DROP TABLE backup_storage_key;
