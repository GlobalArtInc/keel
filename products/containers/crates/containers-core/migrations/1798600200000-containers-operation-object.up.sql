ALTER TABLE containers_operation ADD COLUMN object TEXT;
ALTER TABLE containers_operation ADD COLUMN task TEXT;

CREATE INDEX containers_operation_unfinished ON containers_operation (server_id, object) WHERE state IN ('waiting', 'sent');
