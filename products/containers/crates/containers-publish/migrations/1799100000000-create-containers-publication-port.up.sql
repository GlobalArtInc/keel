CREATE TABLE containers_publication_port (
    server_id TEXT NOT NULL REFERENCES containers_server(id) ON DELETE CASCADE,
    port      INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    site_id   TEXT NOT NULL,
    container TEXT NOT NULL,
    domain    TEXT NOT NULL,
    until     TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (server_id, port, site_id)
);
