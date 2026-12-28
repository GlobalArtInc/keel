ALTER TABLE containers_server DROP CONSTRAINT containers_server_state_check;
ALTER TABLE containers_server ADD CONSTRAINT containers_server_state_check
    CHECK (state IN ('new', 'pending', 'connected', 'silent', 'no_engine', 'no_policy', 'error', 'copied', 'restored', 'revoked'));
