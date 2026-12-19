# Request Contract

Owner: `sdkwork-generations`

Authority: the repository's application API and generated `@sdkwork/generations-app-sdk` operations.
This reference records only the executable binding of the series and e-commerce image workflow.

## Operations

| Operation | When selected | Side effect |
|---|---|---|
| `generations.images.textToImage` | `referenceImages` is absent or empty | Billable create; a new idempotency key per logical action |
| `generations.images.imageEdit` | `referenceImages` contains at least one URL | Billable create; a new idempotency key per logical action |
| `generations.retrieve` | Read generation status | None |
| `generations.results.list` | Read normalized result pages | None |

## Script Input

`node scripts/run.mjs` reads one JSON object on standard input. Unknown fields are rejected.

| Field | Required | Mapping |
|---|---|---|
| `prompt` | yes | Non-empty string -> `body.prompt`. |
| `referenceImages` | no | Ordered image URL array. When present, each becomes `body.parameters.referenceImages[]` as `{"url":"..."}` and selects `generations.images.imageEdit`; absent or empty selects `generations.images.textToImage`. |
| `model` | no | Non-empty string -> `body.model`. |
| `vendor` | no | Non-empty string -> `body.parameters.vendor`. |
| `size` | no | Non-empty string -> `body.parameters.size`. |
| `aspectRatio` | no | Non-empty string -> `body.parameters.generationConfig.aspectRatio`. |
| `imageCount` | no | Positive integer -> `body.parameters.generationConfig.imageCount`. |
| `quality` | no | Non-empty string -> `body.parameters.generationConfig.quality`. |
| `seed` | no | Safe integer -> `body.parameters.seed`. |
| `conversationId` | no | Non-empty string -> `body.conversationId`. |
| `idempotencyKey` | no | Protocol `idempotencyKey`; generated when absent. Reuse only for retries of the same create. |
| `poll` | no | Local only: `timeoutSeconds` 1-600, default 120; `intervalSeconds` 0.5-15, default 2. |

The script creates exactly one generation with the selected operation and waits. It reads the
returned `generationId` through `generations.retrieve`; on settlement it reads all pages from
`generations.results.list`. A still-running generation returns `unavailable` with
`generation.still_running` and `details.generationId`; resume with `scripts/retrieve.mjs` instead
of starting another create.

The normalized `result` matches the other Generations image skills: `generationId`, `operationId`,
`status`, `terminal`, `completed`, `requiresUserAction`, `results[]`, and the create
`idempotencyKey`. It omits internal user, tenant, and organization identifiers.

## Reference Material

- `ecommerce-detail.md` for assembling a product detail module stack; each module invocation uses
  this script and references the accepted product image URL as needed.
- `series-consistency.md` for keeping a series anchored. Create the anchor through this script,
  then supply its accepted URL in `referenceImages` for subsequent derived pieces.

All references remain constraints: preserve the user's order, declared invariants, aspect ratio,
size, copy, and count. Never invent a provider, asset id, or result URL. Session, login, consent,
balance, quota, and permission outcomes are handled by the runtime capability bridge as described
by `SKILL_CAPABILITY_PROTOCOL_SPEC.md`; this script does not create a login or second credential.
