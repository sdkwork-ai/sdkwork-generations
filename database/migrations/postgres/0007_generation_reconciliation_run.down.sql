-- sdkwork:migration
-- id: 0007_generation_reconciliation_run
-- engine: postgres
-- module: sdkwork-generations
-- purpose: Remove persisted reconciliation runs.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;

DROP INDEX IF EXISTS idx_generation_reconciliation_run_tenant_created;
DROP TABLE IF EXISTS generation_reconciliation_run;

COMMIT;
