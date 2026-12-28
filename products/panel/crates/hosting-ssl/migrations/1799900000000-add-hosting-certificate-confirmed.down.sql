ALTER TABLE hosting_certificate
    DROP COLUMN reissue_tries,
    DROP COLUMN reissue_at,
    DROP COLUMN confirmed;
