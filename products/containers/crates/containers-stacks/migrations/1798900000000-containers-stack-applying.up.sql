ALTER TABLE containers_stack ADD COLUMN applying_sealed TEXT;
ALTER TABLE containers_stack ADD COLUMN expected INTEGER NOT NULL DEFAULT 0;
