ALTER TABLE hosting_user ADD COLUMN behind BOOLEAN NOT NULL DEFAULT false;
UPDATE hosting_user SET behind = true WHERE state = 'suspended';
