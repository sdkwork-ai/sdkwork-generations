# sdkwork-generations-workspace
repository-kind: application

Domain: intelligence
Capability: generations-workspace
Package type: node-package
Status: standard

This README is the SDKWork module entrypoint for `sdkwork-generations-workspace`. The machine-readable component contract is `specs/component.spec.json`; canonical standards are under `../sdkwork-specs/`.

## Application Surfaces

This repository contains multiple application surfaces under `apps/`:

- `apps/sdkwork-generations-pc/`: PC browser/desktop application (React + Tauri)
- `apps/sdkwork-generations-h5/`: H5 mobile web application (React)
- `apps/sdkwork-generations-flutter-mobile/`: Flutter mobile application (Dart)

Each application root follows its corresponding SDKWork architecture standard:
- PC: `APP_PC_ARCHITECTURE_SPEC.md`
- H5: `APP_H5_ARCHITECTURE_SPEC.md`
- Flutter: `FLUTTER_APP_MOBILE_ARCHITECTURE_SPEC.md`

## Public API

- `.`

## Required SDK Surface

- None declared in `specs/component.spec.json`.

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

## Documentation Canon

- [docs/README.md](docs/README.md)
- [docs/product/prd/PRD.md](docs/product/prd/PRD.md)
- [docs/architecture/tech/TECH_ARCHITECTURE.md](docs/architecture/tech/TECH_ARCHITECTURE.md)

## Application Roots

- [apps directory index](apps/README.md)

<!-- sdkwork:open-source:start -->
## License

This repository is licensed under `AGPL-3.0-or-later`; see [LICENSE](LICENSE). When a `COMMERCIAL-LICENSE.md` file is present, it governs commercial licensing terms.

SDK integration documentation starts at [sdks/README.md](sdks/README.md). Family-level agent guides live at `sdks/<family>/AGENTS.md` with machine-readable capability indexes at `sdks/<family>/sdk-capabilities.json`.
<!-- sdkwork:open-source:end -->
