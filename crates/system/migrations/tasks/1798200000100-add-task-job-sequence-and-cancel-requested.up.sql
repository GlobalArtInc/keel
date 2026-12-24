ALTER TABLE task_job
    ADD COLUMN sequence TEXT[],
    ADD COLUMN cancel_requested BOOLEAN NOT NULL DEFAULT FALSE;
