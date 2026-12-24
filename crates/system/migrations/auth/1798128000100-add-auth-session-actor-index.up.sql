CREATE INDEX auth_session_actor_principal_id ON auth_session (actor_principal_id) WHERE actor_principal_id IS NOT NULL;
