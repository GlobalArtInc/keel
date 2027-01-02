CREATE INDEX auth_session_su_id_hash ON auth_session (su_id_hash) WHERE su_id_hash IS NOT NULL;
