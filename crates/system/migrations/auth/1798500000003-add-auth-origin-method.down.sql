DROP INDEX auth_session_method;

ALTER TABLE auth_token
    DROP COLUMN signed_in_id;

ALTER TABLE auth_token
    DROP COLUMN method;

ALTER TABLE auth_login_challenge
    DROP COLUMN method;

ALTER TABLE auth_session
    DROP COLUMN method;
