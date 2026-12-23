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
    started_by   TEXT NOT NULL,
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
    name           TEXT NOT NULL,
    position       TEXT COLLATE "C" NOT NULL,
    records        INT,
    payload        JSONB NOT NULL,
    sealed         TEXT,
    digest         TEXT NOT NULL,
    choice         TEXT NOT NULL DEFAULT 'import' CHECK (choice IN ('import', 'skip', 'rename')),
    target_name    TEXT,
    planned_name   TEXT,
    problems       JSONB NOT NULL DEFAULT '[]',
    plan           JSONB NOT NULL DEFAULT '[]',
    run_problems   JSONB NOT NULL DEFAULT '[]',
    action         TEXT CHECK (action IN ('create', 'update', 'unchanged', 'blocked', 'not_carried', 'skipped', 'gone')),
    target_id      TEXT,
    applied_digest TEXT,
    applied        JSONB,
    created_by_run TEXT REFERENCES import_run(id) ON DELETE SET NULL,
    run_id         TEXT REFERENCES import_run(id) ON DELETE SET NULL,
    state          TEXT NOT NULL DEFAULT 'planned' CHECK (state IN ('planned', 'applied', 'failed', 'undone')),
    error          TEXT,
    error_params   JSONB,
    updated_at     TIMESTAMPTZ NOT NULL,
    UNIQUE (source_id, kind, source_key)
);

CREATE INDEX import_object_position ON import_object (source_id, position);
CREATE INDEX import_object_snapshot ON import_object (snapshot_id);
CREATE INDEX import_object_run ON import_object (run_id);
CREATE INDEX import_object_created_by_run ON import_object (created_by_run);

CREATE TABLE import_secret (
    id         TEXT PRIMARY KEY,
    run_id     TEXT NOT NULL REFERENCES import_run(id) ON DELETE CASCADE,
    object_id  TEXT NOT NULL REFERENCES import_object(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL,
    subject    TEXT NOT NULL,
    login      TEXT NOT NULL,
    sealed     TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX import_secret_run ON import_secret (run_id);
CREATE INDEX import_secret_object ON import_secret (object_id);
CREATE INDEX import_secret_created ON import_secret (created_at);

CREATE FUNCTION import_effective(problems JSONB, run_problems JSONB, plan JSONB, action TEXT)
RETURNS JSONB LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN action IN ('skipped', 'not_carried', 'gone') THEN plan
        ELSE problems || run_problems || plan
    END
$$;

CREATE FUNCTION import_failed(state TEXT, action TEXT, error TEXT) RETURNS BOOLEAN
LANGUAGE sql IMMUTABLE AS $$
    SELECT coalesce(state = 'failed' AND error IS NOT NULL
                    AND action NOT IN ('skipped', 'gone', 'not_carried'), false)
$$;

CREATE FUNCTION import_severity(changes JSONB) RETURNS TEXT
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN jsonb_path_exists(changes, '$[*] ? (@.severity == "blocker")') THEN 'blocker'
        WHEN jsonb_path_exists(changes, '$[*] ? (@.severity == "warning")') THEN 'warning'
        WHEN jsonb_path_exists(changes, '$[*] ? (@.severity == "info")') THEN 'info'
    END
$$;

CREATE VIEW import_plan AS
SELECT o.id, o.source_id, o.id AS object_id, o.position, o.kind, o.name, o.planned_name, o.records,
       o.choice, s.action,
       CASE WHEN s.action = 'failed' THEN 'blocker' ELSE import_severity(c.changes) END AS severity,
       CASE WHEN s.action = 'failed'
            THEN jsonb_build_array(jsonb_build_object('severity', 'blocker', 'key', o.error,
                                                      'params', coalesce(o.error_params, '{}'::jsonb)))
                 || c.changes
            ELSE c.changes END AS changes
FROM import_object o,
     LATERAL (SELECT CASE
                 WHEN o.state = 'applied' AND o.action IN ('create', 'unchanged') THEN 'applied'
                 WHEN import_failed(o.state, o.action, o.error) THEN 'failed'
                 ELSE o.action
             END AS action) s,
     LATERAL (SELECT jsonb_path_query_array(import_effective(o.problems, o.run_problems, o.plan, o.action),
                                            '$[*] ? (!(exists(@.record)))') AS changes) c
UNION ALL
SELECT o.id || '.' || r.ordinal, o.source_id, o.id, o.position || chr(2) || lpad(r.ordinal::text, 9, '0'),
       'record', (r.problem->'record'->>'name') || ' ' || (r.problem->'record'->>'type'),
       NULL, NULL, NULL,
       CASE WHEN o.action IN ('gone', 'skipped') THEN o.action ELSE 'not_carried' END,
       CASE WHEN o.action IN ('gone', 'skipped') THEN NULL ELSE r.problem->>'severity' END,
       CASE WHEN o.action IN ('gone', 'skipped') THEN '[]'::jsonb ELSE jsonb_build_array(r.problem) END
FROM import_object o,
     LATERAL jsonb_array_elements(o.problems || o.run_problems) WITH ORDINALITY AS r(problem, ordinal)
WHERE r.problem ? 'record';
