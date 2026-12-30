# GENERATIONS Database Module

Canonical lifecycle assets for `sdkwork-generations` per `DATABASE_FRAMEWORK_SPEC.md`.

- moduleId: `generations`
- serviceCode: `GENERATIONS`
- tablePrefix: `generation_`

## Initialization state

This module is in **initialization state** for greenfield deployments:

1. **Baseline**: `database/ddl/baseline/{engine}/0001_generations_baseline.sql` contains the consolidated DDL snapshot for the active generation tables.
2. **Migrations** - `database/migrations/{engine}/` carries 14 ordered incremental migration(s); the committed baseline plus these migrations replay to the current contract.
3. **Drift**: run `pnpm db:drift:check` before release.

## Commands

```bash
pnpm run db:validate
pnpm run db:materialize:contract
pnpm run db:plan
pnpm run db:init
pnpm run db:migrate
pnpm run db:seed
pnpm run db:status
pnpm run db:drift:check
```
