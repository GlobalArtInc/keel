ALTER TABLE vm_operation
    DROP COLUMN detail;
ALTER TABLE vm_machine
    DROP COLUMN seal_task_id,
    DROP COLUMN started_at,
    DROP COLUMN seed_sealed;
