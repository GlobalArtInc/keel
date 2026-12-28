DELETE FROM hosting_backup_rebuild WHERE lost;
ALTER TABLE hosting_backup_rebuild DROP COLUMN lost;
