DROP INDEX containers_operation_unfinished;
ALTER TABLE containers_operation DROP COLUMN task;
ALTER TABLE containers_operation DROP COLUMN object;
