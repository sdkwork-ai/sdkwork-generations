-- sdkwork:migration
-- id: 0011_generation_storage_preference
-- engine: postgres
-- module: sdkwork-generations
-- purpose: Roll back the per-user auto-save switch for Drive delivery.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;

DROP TABLE IF EXISTS generation_storage_preference;

COMMIT;
