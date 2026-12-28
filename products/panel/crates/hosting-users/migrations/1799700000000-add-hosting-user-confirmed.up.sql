ALTER TABLE hosting_user ADD COLUMN confirmed BOOLEAN NOT NULL DEFAULT false;
UPDATE hosting_user SET confirmed = true;
