-- sdkwork:migration
-- id: 0009_generation_attempt_traceability
-- engine: postgres
-- module: sdkwork-generations
-- purpose: Roll back the generation attempt traceability schema.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;

ALTER TABLE generation_result DROP COLUMN IF EXISTS attempt_no;
DROP TABLE IF EXISTS generation_attempt;

COMMIT;
