-- sdkwork:migration
-- id: 0007_generation_reconciliation_run
-- engine: postgres
-- module: sdkwork-generations
-- purpose: Persist operator-requested reconciliation runs behind the
--   backend API instead of answering a synthetic identifier.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;

CREATE TABLE IF NOT EXISTS generation_reconciliation_run (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    source_provider TEXT,
    operator_id TEXT NOT NULL,
    dry_run BOOLEAN NOT NULL DEFAULT FALSE,
    status TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS idx_generation_reconciliation_run_tenant_created
    ON generation_reconciliation_run (tenant_id, created_at DESC, id DESC);

COMMIT;
