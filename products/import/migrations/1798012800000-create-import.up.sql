CREATE TABLE import_source (
    id         TEXT PRIMARY KEY,
    source_key TEXT NOT NULL UNIQUE CHECK (source_key ~ '^[0-9a-f]{16}$'),
    flavour    TEXT NOT NULL,
    label      TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE import_snapshot (
    id           TEXT PRIMARY KEY,
    source_id    TEXT NOT NULL REFERENCES import_source(id) ON DELETE CASCADE,
    file         TEXT NOT NULL,
    sha256       TEXT NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    size         BIGINT NOT NULL CHECK (size >= 0),
    read_at      TIMESTAMPTZ,
    parts        TEXT[] NOT NULL,
    options      JSONB NOT NULL,
    state        TEXT NOT NULL CHECK (state IN ('checking', 'ready', 'failed')),
    error        TEXT,
    error_params JSONB,
    counts       JSONB NOT NULL DEFAULT '{}',
    created_at   TIMESTAMPTZ NOT NULL
);

CREATE INDEX import_snapshot_source ON import_snapshot (source_id, created_at);

CREATE TABLE import_run (
    id           TEXT PRIMARY KEY,
    source_id    TEXT NOT NULL REFERENCES import_source(id) ON DELETE CASCADE,
    snapshot_id  TEXT NOT NULL REFERENCES import_snapshot(id),
    task_id      TEXT,
    kind         TEXT NOT NULL CHECK (kind IN ('import', 'undo')),
    undoes       TEXT REFERENCES import_run(id),
    options      JSONB NOT NULL,
    counts       JSONB NOT NULL DEFAULT '{}',
    state        TEXT NOT NULL,
    error        TEXT,
    error_params JSONB,
    started_at   TIMESTAMPTZ NOT NULL,
    finished_at  TIMESTAMPTZ
);

CREATE INDEX import_run_source ON import_run (source_id, started_at);
CREATE INDEX import_run_snapshot ON import_run (snapshot_id);

CREATE TABLE import_object (
    id             TEXT PRIMARY KEY,
    source_id      TEXT NOT NULL REFERENCES import_source(id) ON DELETE CASCADE,
    snapshot_id    TEXT NOT NULL REFERENCES import_snapshot(id),
    kind           TEXT NOT NULL,
    source_key     TEXT NOT NULL,
    parent_key     TEXT,
    payload        JSONB NOT NULL,
    sealed         TEXT,
    digest         TEXT NOT NULL,
    choice         TEXT NOT NULL DEFAULT 'import' CHECK (choice IN ('import', 'skip', 'rename')),
    target_name    TEXT,
    problems       JSONB NOT NULL DEFAULT '[]',
    action         TEXT CHECK (action IN ('create', 'update', 'unchanged', 'blocked', 'not_carried', 'gone')),
    target_id      TEXT,
    applied_digest TEXT,
    created_by_run TEXT REFERENCES import_run(id) ON DELETE SET NULL,
    run_id         TEXT REFERENCES import_run(id) ON DELETE SET NULL,
    state          TEXT NOT NULL DEFAULT 'planned' CHECK (state IN ('planned', 'applied', 'failed', 'undone')),
    error          TEXT,
    error_params   JSONB,
    updated_at     TIMESTAMPTZ NOT NULL,
    UNIQUE (source_id, kind, source_key)
);

CREATE INDEX import_object_snapshot ON import_object (snapshot_id);
CREATE INDEX import_object_run ON import_object (run_id);
CREATE INDEX import_object_created_by_run ON import_object (created_by_run);

CREATE TABLE import_secret (
    id         TEXT PRIMARY KEY,
    run_id     TEXT NOT NULL REFERENCES import_run(id) ON DELETE CASCADE,
    object_id  TEXT REFERENCES import_object(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL,
    subject    TEXT NOT NULL,
    sealed     TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX import_secret_run ON import_secret (run_id);
CREATE INDEX import_secret_object ON import_secret (object_id);
CREATE INDEX import_secret_created ON import_secret (created_at);
