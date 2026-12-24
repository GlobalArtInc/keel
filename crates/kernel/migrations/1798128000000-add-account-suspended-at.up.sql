ALTER TABLE keel_account
    ADD COLUMN suspended_at TIMESTAMPTZ;

UPDATE keel_account
SET suspended_at = GREATEST(now(), updated_at)
WHERE state = 'suspended';
