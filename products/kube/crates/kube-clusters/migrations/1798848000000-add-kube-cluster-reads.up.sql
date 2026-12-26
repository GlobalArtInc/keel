ALTER TABLE kube_cluster
    ADD COLUMN reads JSONB CHECK (reads IS NULL OR coalesce(reads ->> 'mode', '') IN ('only', 'except')),
    ADD COLUMN namespaces_total INTEGER,
    ADD COLUMN namespaces_read INTEGER;
