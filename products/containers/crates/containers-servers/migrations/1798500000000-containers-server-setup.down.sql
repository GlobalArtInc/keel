UPDATE containers_server SET state = 'error' WHERE state = 'no_policy';
ALTER TABLE containers_server DROP CONSTRAINT containers_server_state_check;
ALTER TABLE containers_server ADD CONSTRAINT containers_server_state_check
    CHECK (state IN ('new', 'connected', 'silent', 'no_engine', 'error'));
