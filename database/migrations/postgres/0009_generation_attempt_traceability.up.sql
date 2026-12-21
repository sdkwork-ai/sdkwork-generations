-- sdkwork:migration
-- id: 0009_generation_attempt_traceability
-- engine: postgres
-- module: sdkwork-generations
-- purpose: Record every dispatch/retry attempt of a generation (vendor,
--   requested model, vendor task id, status, error, result count) and stamp
--   each result row with the attempt that produced it, so results are
--   traceable and a retry can never mix task ids/results across attempts.
-- reversible: true
-- rollback: down-migration
-- transactional: true
-- lock: lightweight
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;

CREATE TABLE IF NOT EXISTS generation_attempt (
    id TEXT PRIMARY KEY,
    generation_id TEXT NOT NULL REFERENCES generation_record(id) ON DELETE CASCADE,
    tenant_id TEXT NOT NULL,
    attempt_no INTEGER NOT NULL,
    trigger TEXT NOT NULL,
    source_provider TEXT NOT NULL DEFAULT '',
    requested_model TEXT,
    source_job_id TEXT,
    status TEXT NOT NULL DEFAULT 'queued',
    error_code TEXT,
    error_message TEXT,
    result_count INTEGER NOT NULL DEFAULT 0,
    started_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    completed_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CHECK (attempt_no >= 1),
    CHECK (trigger IN ('create', 'retry')),
    CHECK (status IN ('queued', 'running', 'requires_action', 'succeeded', 'failed', 'canceled')),
    CHECK (result_count >= 0),
    UNIQUE (generation_id, attempt_no)
);

CREATE INDEX IF NOT EXISTS idx_generation_attempt_generation_no
    ON generation_attempt (generation_id, attempt_no DESC);
CREATE INDEX IF NOT EXISTS idx_generation_attempt_provider_job
    ON generation_attempt (source_provider, source_job_id)
    WHERE source_job_id IS NOT NULL;

ALTER TABLE generation_result
    ADD COLUMN IF NOT EXISTS attempt_no INTEGER NOT NULL DEFAULT 1;

COMMIT;
