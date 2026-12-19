-- sdkwork:migration
-- id: 0008_generation_action_idempotency
-- engine: postgres
-- module: sdkwork-generations
-- purpose: Remove management-action idempotency receipts.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;

DROP INDEX IF EXISTS idx_generation_action_receipt_generation;
DROP TABLE IF EXISTS generation_action_receipt;

COMMIT;
