-- sdkwork:migration
-- id: 0010_generation_result_url_expiry
-- engine: postgres
-- module: sdkwork-generations
-- purpose: Roll back the provider URL expiry column of generation results.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;

DROP INDEX IF EXISTS idx_generation_result_expires_at;
ALTER TABLE generation_result DROP COLUMN IF EXISTS expires_at;

COMMIT;
