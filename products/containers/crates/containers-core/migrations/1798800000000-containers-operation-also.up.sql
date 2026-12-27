ALTER TABLE containers_operation ADD COLUMN also JSONB NOT NULL DEFAULT '[]'::jsonb;
