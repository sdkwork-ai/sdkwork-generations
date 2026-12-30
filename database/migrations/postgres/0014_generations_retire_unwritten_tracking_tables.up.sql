-- sdkwork:migration
-- id: 0014_generations_retire_unwritten_tracking_tables
-- engine: postgres
-- module: generations
-- purpose: Retire two never-written legacy tracking tables:
--     * generation_record_source_ref - no runtime reader or writer records
--       provider source references; generation records carry their source
--       identity directly;
--     * generation_record_projection - the list endpoints read the canonical
--       generation_record table with its owner/list indexes instead of an
--       unwritten projection.
-- reversible: false
-- rollback: forward-fix
-- transactional: true
-- lock: exclusive
-- lock_timeout: 2s
-- statement_timeout: 30s

BEGIN;

DROP TABLE IF EXISTS generation_record_projection;
DROP TABLE IF EXISTS generation_record_source_ref;

COMMIT;
