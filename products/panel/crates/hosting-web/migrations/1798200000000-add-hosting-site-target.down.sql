UPDATE hosting_site SET state = 'error' WHERE state = 'removing';
ALTER TABLE hosting_site
    DROP CONSTRAINT hosting_site_state_check,
    ADD CONSTRAINT hosting_site_state_check CHECK (state IN ('pending', 'active', 'error'));
ALTER TABLE hosting_site DROP COLUMN certificate_asked;
ALTER TABLE hosting_site DROP COLUMN zone_asked;
ALTER TABLE hosting_site DROP COLUMN origin;
ALTER TABLE hosting_site DROP COLUMN target;
