-- sdkwork:migration
-- id: 0013_generations_baseline_reconcile
-- engine: postgres
-- module: generations
-- purpose: Reconcile the owner idempotency unique index skipped by the consolidated baseline.
-- reversible: false
-- rollback: forward-fix (reconciles schema objects skipped by baseline coverage; removing them would restore the drifted schema)
-- transactional: true
-- lock: table
-- lock_timeout: 5s
-- statement_timeout: 60s

BEGIN;

CREATE UNIQUE INDEX IF NOT EXISTS ux_generation_record_owner_idempotency
    ON generation_record (tenant_id, organization_id, user_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;

COMMIT;
