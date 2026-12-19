-- sdkwork:migration
-- id: 0006_generation_record_idempotency
-- engine: postgres
-- module: sdkwork-generations
-- purpose: One durable idempotency key per authenticated owner and organization.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;
CREATE UNIQUE INDEX IF NOT EXISTS ux_generation_record_owner_idempotency
    ON generation_record (tenant_id, organization_id, user_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL;
COMMIT;
