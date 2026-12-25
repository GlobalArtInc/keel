ALTER TABLE hosting_site ADD COLUMN target TEXT CHECK (target IS NULL OR php IS NULL);
ALTER TABLE hosting_site ADD COLUMN origin TEXT;
ALTER TABLE hosting_site ADD COLUMN zone_asked BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE hosting_site ADD COLUMN certificate_asked BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE hosting_site
    DROP CONSTRAINT hosting_site_state_check,
    ADD CONSTRAINT hosting_site_state_check CHECK (state IN ('pending', 'active', 'error', 'removing'));
