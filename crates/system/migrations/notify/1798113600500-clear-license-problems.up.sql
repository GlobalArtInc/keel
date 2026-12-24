UPDATE notify_problem
SET cleared_at = now(), updated_at = now()
WHERE source = 'license.lease' AND cleared_at IS NULL;
