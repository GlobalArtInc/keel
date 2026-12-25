ALTER TABLE update_run
    ADD COLUMN failed_at TIMESTAMPTZ,
    ADD COLUMN error TEXT;
