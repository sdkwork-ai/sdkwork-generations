# Request Contract

Owner: `sdkwork-generations`

Authority: the repository's application API and generated `@sdkwork/generations-app-sdk` operations.
This reference records only this skill's binding; the API/SDK contract remains authoritative.

## Operations

| Operation | When selected | Side effect |
|---|---|---|
| `generations.videos.textToVideo` | `referenceImages` is absent or empty | Billable create; send a new idempotency key per logical action |
| `generations.videos.imageToVideo` | `referenceImages` contains at least one URL | Billable create; send a new idempotency key per logical action |
| `generations.retrieve` | Read and refresh generation status | None |
| `generations.results.list` | Read result pages after settlement | None |

This skill does not bind `videoExtend`, avatar, or motion-mimicry operations.

## Script Input

`node scripts/run.mjs` reads one JSON object on standard input. Unknown fields are rejected.

| Field | Required | Rule and mapping |
|---|---|---|
| `prompt` | yes | Non-empty string -> `body.prompt`. |
| `referenceImages` | no | Ordered array of image URL strings. When non-empty they become `body.parameters.referenceImages[]` as `{"url":"..."}` and select `imageToVideo`; an empty or absent array selects `textToVideo`. |
| `lastFrame` | no | Image URL string -> `body.parameters.imageTail`. It is accepted only when at least one `referenceImages` entry supplies the first frame. |
| `model` | no | Non-empty string -> `body.model`. Omit unless the user fixed it. |
| `vendor` | no | Non-empty string -> `body.parameters.vendor`. Do not guess a provider. |
| `durationSeconds` | no | Positive number -> `body.parameters.generationConfig.durationSeconds`. |
| `aspectRatio` | no | Non-empty string -> `body.parameters.generationConfig.aspectRatio`. |
| `resolution` | no | Non-empty string -> `body.parameters.generationConfig.resolution`. |
| `seed` | no | Safe integer -> `body.parameters.seed`. |
| `negativePrompt` | no | Non-empty string -> `body.parameters.negativePrompt`. |
| `mode` | no | Non-empty string -> `body.parameters.mode`. |
| `cfgScale` | no | Number greater than or equal to zero -> `body.parameters.cfgScale`. |
| `conversationId` | no | Non-empty string -> `body.conversationId`. It groups a conversation; it is not a context selector. |
| `idempotencyKey` | no | Non-empty string sent as the protocol `idempotencyKey`; the script generates one when absent. Reuse it only for retries of the same create. |
| `poll` | no | Local polling only: `timeoutSeconds` 1-600, default 120; `intervalSeconds` 0.5-15, default 2. |

The script omits empty optional objects. A `lastFrame` without `referenceImages` returns
`invalid-input` with `video.first_frame_required`.

### Examples

Text to video:

```json
{
  "prompt": "A slow dolly shot through a rain-wet night market, warm lantern light, 16:9",
  "durationSeconds": 5,
  "aspectRatio": "16:9",
  "resolution": "1080p"
}
```

Image to video:

```json
{
  "prompt": "The camera slowly pushes toward the product while the tide moves behind it",
  "referenceImages": ["https://example.test/product-first-frame.png"],
  "lastFrame": "https://example.test/product-last-frame.png",
  "aspectRatio": "16:9"
}
```

## Create And Retrieve Flow

1. `run.mjs` calls exactly one create operation: `textToVideo` with no reference frames, or
   `imageToVideo` with references. It sends the generated or supplied idempotency key.
2. It reads `result.generation.id` and polls `generations.retrieve` with
   `input.path.generationId` until settlement or the wait budget.
3. `succeeded`, `failed`, `canceled`, and `requires_action` are settled. `queued` and `running`
   continue polling. No other status is accepted as a wait state.
4. On `succeeded`, it reads all pages from `generations.results.list` using `generationId`,
   `pageSize`, and `pageInfo.nextCursor`.
5. Resume with `node scripts/retrieve.mjs` and `{"generationId":"<id>"}`. Retrieval never creates a
   replacement video.

## Normalized Success Result

The success result carries `generationId`, the selected `operationId`, `status`, `terminal`,
`completed`, `requiresUserAction`, `idempotencyKey`, and `results[]` with `url`, `assetId`,
`kind`, `contentType`, `width`, `height`, and `durationMs` when the service reports them. It omits
internal user, tenant, and organization identifiers. A result with a missing URL has `url: null`
and is not a delivered clip.

A still-running job returns `unavailable` / `generation.still_running`, `retryable: true`, with
`details.generationId`. Resume with `retrieve.mjs`; never create again for the same action.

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

Explicit terminal and validation codes include `video.first_frame_required`,
`generation.failed`, `generation.canceled`, and `generation.no_results`. None authorizes another
create without a new user action.
