ALTER TABLE auth_token ADD COLUMN parent_token_id TEXT;
ALTER TABLE auth_login_key ADD COLUMN parent_token_id TEXT;
ALTER TABLE auth_session ADD COLUMN parent_token_id TEXT;
CREATE INDEX auth_token_parent_token ON auth_token (parent_token_id) WHERE parent_token_id IS NOT NULL;
CREATE INDEX auth_login_key_parent_token ON auth_login_key (parent_token_id) WHERE parent_token_id IS NOT NULL;
CREATE INDEX auth_session_parent_token ON auth_session (parent_token_id) WHERE parent_token_id IS NOT NULL;
