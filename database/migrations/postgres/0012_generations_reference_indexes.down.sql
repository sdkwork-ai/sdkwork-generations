-- sdkwork:migration
-- id: 0012_generations_reference_indexes
-- engine: postgres
-- module: generations
-- purpose: Revert the reference/tenant supporting indexes.
-- reversible: true
-- rollback: down-migration
-- transactional: false
-- lock: share-update-exclusive (DROP INDEX CONCURRENTLY does not block reads/writes)
-- lock_timeout: 5s
-- statement_timeout: 60min

SET lock_timeout = '5s';
SET statement_timeout = '60min';

DROP INDEX CONCURRENTLY IF EXISTS idx_generation_record_source_ref_generation_id;
DROP INDEX CONCURRENTLY IF EXISTS idx_generation_dispatch_job_generation_id;
DROP INDEX CONCURRENTLY IF EXISTS idx_generation_source_inbox_event_tenant_scope;
DROP INDEX CONCURRENTLY IF EXISTS idx_generation_timeline_event_tenant_scope;
DROP INDEX CONCURRENTLY IF EXISTS idx_generation_outbox_event_tenant_scope;
DROP INDEX CONCURRENTLY IF EXISTS idx_generation_attempt_tenant_scope;
