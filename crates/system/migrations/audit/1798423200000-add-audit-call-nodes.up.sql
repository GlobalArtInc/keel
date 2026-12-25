ALTER TABLE audit_call ADD COLUMN nodes TEXT[] NOT NULL DEFAULT '{}';

CREATE INDEX audit_call_nodes ON audit_call USING GIN (nodes) WHERE nodes <> '{}';
