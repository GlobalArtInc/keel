ALTER TABLE hosting_backup
    ADD COLUMN left_out BIGINT,
    ADD COLUMN left_out_first TEXT;
