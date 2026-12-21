-- sdkwork:migration
-- id: 0011_generation_storage_preference
-- engine: postgres
-- module: sdkwork-generations
-- purpose: Per-user opt-in for automatically copying generated media into
--   SDKWork Drive. Generated results stay at the vendor (remote_only) by
--   default; a user who bought a storage capability and switched auto-save on
--   gets to_drive delivery when the storage-center policy allows it. A user
--   who explicitly switched it off keeps remote_only even when a broader
--   tenant/organization policy says to_drive.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;

CREATE TABLE IF NOT EXISTS generation_storage_preference (
    tenant_id TEXT NOT NULL,
    organization_id TEXT NOT NULL DEFAULT '0',
    user_id TEXT NOT NULL,
    auto_save_to_drive BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (tenant_id, organization_id, user_id)
);

COMMENT ON TABLE generation_storage_preference IS
    'Per-user auto-save switch for copying generated media into SDKWork Drive.';

COMMENT ON COLUMN generation_storage_preference.auto_save_to_drive IS
    'TRUE when the user switched automatic Drive sync on; FALSE keeps generated results remote_only.';

COMMIT;
