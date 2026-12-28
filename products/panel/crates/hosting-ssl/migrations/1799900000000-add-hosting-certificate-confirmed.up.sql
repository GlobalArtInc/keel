ALTER TABLE hosting_certificate
    ADD COLUMN confirmed BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN reissue_at TIMESTAMPTZ,
    ADD COLUMN reissue_tries INTEGER NOT NULL DEFAULT 0;
UPDATE hosting_certificate SET confirmed = true;
