ALTER TABLE auth_login_challenge
    DROP COLUMN remember;

ALTER TABLE auth_session
    DROP COLUMN active_at;

ALTER TABLE auth_session
    DROP COLUMN remembered;
