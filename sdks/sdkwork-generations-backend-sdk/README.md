# sdkwork-generations-backend-sdk

Domain: intelligence
Capability: generations
Package type: sdk-family
Status: standardized

This README is the SDKWork module entrypoint for `sdkwork-generations-backend-sdk`. The machine-readable component contract is `specs/component.spec.json`; canonical standards are under `../../../sdkwork-specs/`.

## Public API

- `.`

## Required SDK Surface

- `SdkworkGenerationsBackendClient`

## Configuration

Configuration keys, runtime entrypoints, and integration contracts are declared in `specs/component.spec.json`. Shared modules must receive configuration through typed bootstrap or service boundaries rather than reading host-local environment state directly.

## SaaS/Private/Local Behavior

This component follows the deployment and runtime rules referenced by its `canonicalSpecs` entries. SaaS, private, and local behavior must stay compatible with the relevant SDKWork specs before implementation changes are made.

## Security

Do not add secrets, live tokens, manual auth headers, or app-local credential handling to this module. Protected API and SDK access must use the generated SDK or approved service boundary declared in the component contract.

## Extension Points

Extension points are limited to public exports, runtime entrypoints, SDK clients, events, and config keys declared in `specs/component.spec.json`.

## Verification

- `pnpm test`

## Owner And Status

Owner and lifecycle status are tracked in `specs/component.spec.json`. Update that contract before changing public integration behavior.

<!-- sdkwork:sdk-docs:start -->
<!-- sdkwork-docs:hash=10073635f68a512798e6ac5422d9696169386b977ae8379758888666dc7088ed template=1 -->
## SDK Capability Reference (Generated)

> Generated from `sdk-manifest.json`, `specs/component.spec.json`, and the family OpenAPI contract by `sdkwork-specs/tools/sync-sdk-docs.mjs`. Do not edit this block by hand; run the sync command after regenerating the SDK.

### Contract

| Fact | Value |
| --- | --- |
| Title | SDKWork Generations Backend API SDK |
| SDK family | `sdkwork-generations-backend-sdk` |
| SDK owner | `sdkwork-generations` |
| API authority | `sdkwork-generations-backend-api` |
| Surface | `backend-api` |
| API prefix | `/backend/v3/api` |
| Protocol | `http-openapi` |
| Auth | dual-token |
| Primary client | `SdkworkGenerationsBackendClient` |
| License | `AGPL-3.0-or-later` |

### Resource Operations

| Resource | Action | HTTP | Auth | Call path | Summary |
| --- | --- | --- | --- | --- | --- |
| `generationsBackend.generationDispatchJobs` | `list` | `GET /backend/v3/api/generations/dispatch_jobs` | dual-token | `generationsBackend.generationDispatchJobs.list` | - |
| `generationsBackend.generationDispatchJobs` | `retrieve` | `GET /backend/v3/api/generations/dispatch_jobs/{dispatchJobId}` | dual-token | `generationsBackend.generationDispatchJobs.retrieve` | - |
| `generationsBackend.generationSourceEvents` | `list` | `GET /backend/v3/api/generations/source_events` | dual-token | `generationsBackend.generationSourceEvents.list` | - |
| `generationsBackend.generationReconciliationRuns` | `create` | `POST /backend/v3/api/generations/reconciliation/runs` | dual-token | `generationsBackend.generationReconciliationRuns.create` | - |

### Language Packages

| Language | Package | Install | Workspace | Status |
| --- | --- | --- | --- | --- |
| TypeScript | `@sdkwork/generations-backend-sdk` | `npm install @sdkwork/generations-backend-sdk` | `sdkwork-generations-backend-sdk-typescript` | materialized |
| Python | `sdkwork-generations-backend-sdk` | `pip install sdkwork-generations-backend-sdk` | `sdkwork-generations-backend-sdk-python` | declared |
| Go | `github.com/sdkwork/sdkwork-generations-backend-sdk` | `go get github.com/sdkwork/sdkwork-generations-backend-sdk` | `sdkwork-generations-backend-sdk-go` | declared |
| Java | `com.sdkwork:sdkwork-generations-backend-sdk` | `mvn dependency:get -Dartifact=com.sdkwork:sdkwork-generations-backend-sdk:LATEST` | `sdkwork-generations-backend-sdk-java` | declared |
| Rust | `sdkwork-generations-backend-sdk` | `cargo add sdkwork-generations-backend-sdk` | `sdkwork-generations-backend-sdk-rust` | declared |

### Dependency SDKs

No dependency SDKs declared (`sdkDependencies: []`).

### Agent And Machine Entrypoints

- [AGENTS.md](AGENTS.md) — agent integration guide
- [sdk-capabilities.json](sdk-capabilities.json) — machine-readable capability index
- [generations-backend-sdk-integration/SKILL.md](skills/generations-backend-sdk-integration/SKILL.md) — integration skill (declared in [skills/README.md](skills/README.md))
- Generated language READMEs: `sdkwork-generations-backend-sdk-typescript/generated/server-openapi/README.md`

### Regenerate And Verify

Run from the repository root:

```bash
node sdks/sdkwork-generations-backend-sdk/bin/generate-sdk.mjs
node ../sdkwork-specs/tools/sync-sdk-docs.mjs --repo .
node ../sdkwork-specs/tools/check-sdk-docs-standard.mjs --repo .
```

### License

`AGPL-3.0-or-later` — see repository [LICENSE](../../LICENSE).
<!-- sdkwork:sdk-docs:end -->
