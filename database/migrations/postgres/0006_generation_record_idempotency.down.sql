-- sdkwork:migration
-- id: 0006_generation_record_idempotency
-- engine: postgres
-- module: sdkwork-generations
-- purpose: Remove the owner-scoped generation idempotency index.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;
DROP INDEX IF EXISTS ux_generation_record_owner_idempotency;
COMMIT;
