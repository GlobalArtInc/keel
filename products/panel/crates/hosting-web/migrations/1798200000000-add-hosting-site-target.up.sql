ALTER TABLE hosting_site ADD COLUMN target TEXT CHECK (target IS NULL OR php IS NULL);
ALTER TABLE hosting_site ADD COLUMN origin TEXT;
