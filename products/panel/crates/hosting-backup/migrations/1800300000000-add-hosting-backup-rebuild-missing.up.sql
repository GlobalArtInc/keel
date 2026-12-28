ALTER TABLE hosting_backup_rebuild ADD COLUMN missing JSONB;
UPDATE hosting_backup_rebuild SET missing = '{}' WHERE state = 'partial';
