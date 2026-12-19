-- sdkwork:migration
-- id: 0008_generation_action_idempotency
-- engine: postgres
-- module: sdkwork-generations
-- purpose: Persist completed management-action responses so cancel, retry,
--   favorite, and save-to-assets honor the protocol Idempotency-Key.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;

CREATE TABLE IF NOT EXISTS generation_action_receipt (
    tenant_id TEXT NOT NULL,
    organization_id TEXT NOT NULL DEFAULT '0',
    user_id TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    operation_type TEXT NOT NULL,
    generation_id TEXT NOT NULL REFERENCES generation_record(id) ON DELETE CASCADE,
    request_hash TEXT NOT NULL,
    response_json JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (tenant_id, organization_id, user_id, idempotency_key)
);

CREATE INDEX IF NOT EXISTS idx_generation_action_receipt_generation
    ON generation_action_receipt (generation_id);

COMMIT;
