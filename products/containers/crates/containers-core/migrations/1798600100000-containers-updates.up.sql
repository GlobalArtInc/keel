ALTER TABLE containers_container ADD COLUMN has_previous BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE containers_container ADD COLUMN problems JSONB NOT NULL DEFAULT '[]'::jsonb;
