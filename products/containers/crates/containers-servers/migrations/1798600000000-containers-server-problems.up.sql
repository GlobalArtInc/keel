ALTER TABLE containers_server ADD COLUMN problems JSONB NOT NULL DEFAULT '[]'::jsonb;
