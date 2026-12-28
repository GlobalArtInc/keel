ALTER TABLE hosting_database_user
    ADD COLUMN uncompared BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN kept_method TEXT,
    ADD COLUMN kept_secret_enc TEXT;
ALTER TABLE hosting_database_user ALTER COLUMN uncompared SET DEFAULT true;
