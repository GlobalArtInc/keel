CREATE TABLE kube_cluster_load (
    cluster_id     TEXT NOT NULL REFERENCES kube_cluster(id) ON DELETE CASCADE,
    at             TIMESTAMPTZ NOT NULL,
    cpu            DOUBLE PRECISION CHECK (cpu BETWEEN 0 AND 1),
    cpu_samples    INTEGER NOT NULL DEFAULT 0,
    memory         DOUBLE PRECISION CHECK (memory BETWEEN 0 AND 1),
    memory_samples INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (cluster_id, at),
    CHECK ((cpu IS NULL) = (cpu_samples = 0)),
    CHECK ((memory IS NULL) = (memory_samples = 0))
);
