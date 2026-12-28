ALTER TABLE hosting_backup_rebuild
    DROP COLUMN returned_at,
    DROP COLUMN live,
    DROP COLUMN broken,
    DROP COLUMN late;
