UPDATE containers_server SET state = 'silent' WHERE state IN ('pending', 'copied', 'restored', 'revoked');
ALTER TABLE containers_server DROP CONSTRAINT containers_server_state_check;
ALTER TABLE containers_server ADD CONSTRAINT containers_server_state_check
    CHECK (state IN ('new', 'connected', 'silent', 'no_engine', 'no_policy', 'error'));
