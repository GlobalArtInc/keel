ALTER TABLE auth_session ADD COLUMN method TEXT;
ALTER TABLE auth_login_challenge ADD COLUMN method TEXT;
ALTER TABLE auth_token ADD COLUMN method TEXT;
ALTER TABLE auth_token ADD COLUMN signed_in_id TEXT;
CREATE INDEX auth_session_method ON auth_session (method, created_at) WHERE method IS NOT NULL;
UPDATE auth_session SET method = 'password'
WHERE kind = 'session' AND link_principal_id IS NULL AND NOT EXISTS (
    SELECT 1 FROM auth_login_key k WHERE k.principal_id = auth_session.principal_id AND k.used_at = auth_session.created_at);
