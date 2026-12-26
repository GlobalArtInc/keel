ALTER TABLE kube_cluster
    DROP COLUMN namespaces_read,
    DROP COLUMN namespaces_total,
    DROP COLUMN reads;
