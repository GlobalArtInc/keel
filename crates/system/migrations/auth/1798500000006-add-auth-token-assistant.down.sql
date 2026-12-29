DELETE FROM auth_token WHERE assistant IS NOT NULL;

ALTER TABLE auth_token
    DROP COLUMN assistant;
