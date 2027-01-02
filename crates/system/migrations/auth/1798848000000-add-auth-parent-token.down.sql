ALTER TABLE auth_session DROP COLUMN parent_token_id;
ALTER TABLE auth_login_key DROP COLUMN parent_token_id;
ALTER TABLE auth_token DROP COLUMN parent_token_id;
