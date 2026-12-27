CREATE TABLE kube_chart_repository (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL UNIQUE CHECK (length(name) BETWEEN 1 AND 64),
    kind            TEXT NOT NULL CHECK (kind IN ('index', 'oci')),
    url             TEXT NOT NULL UNIQUE CHECK (length(url) <= 2048),
    login           TEXT CHECK (length(login) BETWEEN 1 AND 255),
    password_sealed TEXT,
    etag            TEXT,
    state           TEXT NOT NULL CHECK (state IN ('new', 'ready', 'error')),
    error           TEXT,
    charts          INTEGER NOT NULL DEFAULT 0 CHECK (charts BETWEEN 0 AND 2000),
    is_cut          BOOLEAN NOT NULL DEFAULT false,
    queued_at       TIMESTAMPTZ,
    read_at         TIMESTAMPTZ,
    tried_at        TIMESTAMPTZ,
    failures        INTEGER NOT NULL DEFAULT 0 CHECK (failures >= 0),
    created_at      TIMESTAMPTZ NOT NULL,
    updated_at      TIMESTAMPTZ NOT NULL,
    CHECK ((login IS NULL) = (password_sealed IS NULL)),
    CHECK ((state = 'error') = (error IS NOT NULL))
);

CREATE TABLE kube_chart (
    id            TEXT PRIMARY KEY,
    repository_id TEXT NOT NULL REFERENCES kube_chart_repository(id) ON DELETE CASCADE,
    name          TEXT NOT NULL,
    version       TEXT NOT NULL,
    app_version   TEXT,
    description   TEXT CHECK (length(description) <= 300),
    home          TEXT CHECK (home LIKE 'https://%'),
    kube_version  TEXT,
    deprecated    BOOLEAN NOT NULL,
    versions      JSONB NOT NULL CHECK (jsonb_array_length(versions) BETWEEN 1 AND 1000),
    versions_cut  BOOLEAN NOT NULL,
    changed_at    TIMESTAMPTZ,
    UNIQUE (repository_id, name)
);

CREATE INDEX kube_chart_name ON kube_chart (name);
