ALTER TABLE binder_page
    DROP COLUMN cover_id,
    DROP COLUMN length,
    DROP COLUMN on_disk;
DROP TABLE binder_cover;
