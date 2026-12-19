# Request Contract

Owner: `sdkwork-generations`

Authority: the repository's application API and generated `@sdkwork/generations-app-sdk` operations.
This reference records only this skill's binding; the API/SDK contract remains authoritative.

## Operations

| Operation | Use | Side effect |
|---|---|---|
| `generations.images.imageEdit` | Create a new image derived from supplied reference images | Billable create; send a new idempotency key per logical action |
| `generations.retrieve` | Read generation status and cause the service to refresh it | None |
| `generations.results.list` | Read result pages after settlement | None |

## Script Input

`node scripts/run.mjs` reads one JSON object on standard input. Unknown fields are rejected.

| Field | Required | Rule and mapping |
|---|---|---|
| `prompt` | yes | Non-empty string describing the requested change -> `body.prompt`. |
| `referenceImages` | yes | Non-empty ordered array of image URL strings. Each becomes `body.parameters.referenceImages[]` as `{"url":"..."}` in the order supplied. |
| `model` | no | Non-empty string -> `body.model`. Omit unless the user fixed it. |
| `vendor` | no | Non-empty string -> `body.parameters.vendor`. Do not guess a provider. |
| `size` | no | Non-empty string -> `body.parameters.size`. |
| `aspectRatio` | no | Non-empty string -> `body.parameters.generationConfig.aspectRatio`. |
| `imageCount` | no | Positive integer -> `body.parameters.generationConfig.imageCount`. |
| `quality` | no | Non-empty string -> `body.parameters.generationConfig.quality`. |
| `seed` | no | Safe integer -> `body.parameters.seed`. |
| `conversationId` | no | Non-empty string -> `body.conversationId`. It groups a conversation; it is not a context selector. |
| `idempotencyKey` | no | Non-empty string sent as the protocol `idempotencyKey`; the script generates one when absent. Reuse it only for retries of the same edit. |
| `poll` | no | Local polling only: `timeoutSeconds` 1-600, default 120; `intervalSeconds` 0.5-15, default 2. |

`referenceAssetIds` and arbitrary upload fields are not accepted here. Pass only URLs the user
supplied or a result URL from an earlier confirmed generation. The script does not upload, re-host,
or resolve an asset-id-only reference.

### Example

```json
{
  "prompt": "Change the background to a quiet coastal dusk; keep the bottle shape, label, and cap unchanged.",
  "referenceImages": ["https://example.test/product-reference.png"],
  "aspectRatio": "1:1",
  "imageCount": 1
}
```

## Create And Retrieve Flow

1. `run.mjs` calls `generations.images.imageEdit` once with `input.body` and a generated or supplied
   idempotency key.
2. It reads `result.generation.id` and polls `generations.retrieve` with
   `input.path.generationId` every `intervalSeconds` until settlement or timeout.
3. `succeeded`, `failed`, `canceled`, and `requires_action` are settled. `queued` and `running`
   continue polling. No other status is accepted as a wait state.
4. On `succeeded`, it reads all pages from `generations.results.list` by `generationId` and
   `pageInfo.nextCursor`.
5. To continue without creating, run `node scripts/retrieve.mjs` with
   `{"generationId":"<id>"}`. It calls only retrieve and result-list operations.

## Normalized Success Result

The success result has the same normalized envelope as `image-generation`: `generationId`,
`operationId` (`generations.images.imageEdit`), `status`, `terminal`, `completed`,
`requiresUserAction`, `idempotencyKey`, and `results[]` with `url`, `assetId`, `kind`,
`contentType`, `width`, `height`, and `durationMs` where reported. It contains no user, tenant, or
organization identifiers.

A still-running job returns `unavailable` / `generation.still_running`, `retryable: true`, with
`details.generationId`. Resume with `retrieve.mjs`; never call the edit operation again for the same
action.

## Outcomes

| Outcome | Meaning |
|---|---|
| `ok` + `completed: true` | Terminal success with result entries. |
| `ok` + `requiresUserAction: true` | The service reports `requires_action`; report it and do not create another job. |
| `ok` + `completed: false` | Any other accepted settled state is reported explicitly, not as delivered media. |
| `auth-required`, `consent-required`, `context-required` | The runtime owns the user interaction. |
| `grant-invalid`, `permission-denied`, `insufficient-balance`, `quota-exceeded` | Stop dependent work; these are not login prompts and are not retried by the script. |
| `invalid-input` | Correct the input described by `error.code` and `error.details` before a new attempt. |
| `unavailable` / `failed` | Report the typed code and trace when present. A retry is allowed only when `retryable` is true and the same idempotency key is retained. |

Validation and terminal failures use explicit codes such as `image.reference_images_required`,
`generation.failed`, `generation.canceled`, and `generation.no_results`. None authorizes a second
edit without a new user action.
