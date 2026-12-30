ALTER TABLE vm_machine
    ADD COLUMN seed_sealed  BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN started_at   TIMESTAMPTZ,
    ADD COLUMN seal_task_id TEXT;
ALTER TABLE vm_operation
    ADD COLUMN detail TEXT;
