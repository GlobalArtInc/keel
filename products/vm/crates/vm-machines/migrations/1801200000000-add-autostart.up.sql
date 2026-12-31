ALTER TABLE vm_machine
    ADD COLUMN off_seen_at TIMESTAMPTZ,
    ADD COLUMN tried_boot  TEXT;
