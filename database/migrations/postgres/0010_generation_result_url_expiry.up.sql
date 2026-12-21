-- sdkwork:migration
-- id: 0010_generation_result_url_expiry
-- engine: postgres
-- module: sdkwork-generations
-- purpose: Manage the lifetime of provider-hosted generation results. A
--   result that has not been copied into SDKWork Drive keeps the vendor URL
--   (resource_snapshot.url); the URL expires at finished_at + vendor asset
--   TTL reported by the storage center. Store that expiry next to the result
--   so readers and sweepers can warn before the link dies and can never treat
--   an expired provider URL as a durable asset. A result copied into Drive
--   carries drive_node_id/drive_uri and asset_id instead.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;

ALTER TABLE generation_result
    ADD COLUMN IF NOT EXISTS expires_at TIMESTAMPTZ;

COMMENT ON COLUMN generation_result.expires_at IS
    'Expiry of the provider-hosted media URL (resource_snapshot.expiresAt); NULL when unknown or once the result lives in Drive.';

CREATE INDEX IF NOT EXISTS idx_generation_result_expires_at
    ON generation_result (expires_at)
    WHERE expires_at IS NOT NULL;

COMMIT;
