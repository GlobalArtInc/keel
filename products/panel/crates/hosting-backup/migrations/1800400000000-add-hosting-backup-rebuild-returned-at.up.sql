ALTER TABLE hosting_backup_rebuild
    ADD COLUMN returned_at TIMESTAMPTZ,
    ADD COLUMN live BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN broken BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN late JSONB NOT NULL DEFAULT '{}';
UPDATE hosting_backup_rebuild
SET returned_at = updated_at, live = true, broken = state IN ('failed', 'running')
WHERE missing IS NOT NULL;
