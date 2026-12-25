CREATE TABLE kube_release (
    id            TEXT PRIMARY KEY,
    cluster_id    TEXT NOT NULL REFERENCES kube_cluster(id) ON DELETE CASCADE,
    namespace     TEXT NOT NULL,
    name          TEXT NOT NULL,
    chart         TEXT NOT NULL,
    chart_version TEXT NOT NULL,
    app_version   TEXT,
    revision      INTEGER NOT NULL,
    status        TEXT NOT NULL,
    changed_at    TIMESTAMPTZ,
    seen_at       TIMESTAMPTZ NOT NULL,
    UNIQUE (cluster_id, namespace, name)
);
