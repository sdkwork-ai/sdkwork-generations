# Request Contract

Owner: `sdkwork-generations`

Authority: the repository's application API and generated `@sdkwork/generations-app-sdk` operations.
This reference records only this skill's binding; the API/SDK contract remains authoritative.

## Operations

| Operation | Use | Side effect |
|---|---|---|
| `generations.images.textToImage` | Create new image generation from text | Billable create; send a new idempotency key per logical action |
| `generations.retrieve` | Read generation status and cause the service to refresh it | None |
| `generations.results.list` | Read result pages after settlement | None |

## Script Input

`node scripts/run.mjs` reads one JSON object on standard input. Unknown fields are rejected.

| Field | Required | Rule and mapping |
|---|---|---|
| `prompt` | yes | Non-empty string -> `body.prompt`. |
| `model` | no | Non-empty string -> `body.model`. Omit unless the user fixed it. |
| `vendor` | no | Non-empty string -> `body.parameters.vendor`. Do not guess a provider. |
| `size` | no | Non-empty string -> `body.parameters.size`. |
| `aspectRatio` | no | Non-empty string -> `body.parameters.generationConfig.aspectRatio`. |
| `imageCount` | no | Positive integer -> `body.parameters.generationConfig.imageCount`. |
| `quality` | no | Non-empty string -> `body.parameters.generationConfig.quality`. |
| `seed` | no | Safe integer -> `body.parameters.seed`. |
| `conversationId` | no | Non-empty string -> `body.conversationId`. It groups a conversation; it is not a context selector. |
| `idempotencyKey` | no | Non-empty string sent as the protocol `idempotencyKey`; the script generates one when absent. Reuse it only for retries of the same create. |
| `poll` | no | Local polling only: `timeoutSeconds` 1-600, default 120; `intervalSeconds` 0.5-15, default 2. |

The script omits empty optional objects. It does not create `parameters` unless at least one mapped
field exists. It never maps a field into a URL, HTTP method, header, identity context, or payer.

### Example

```json
{
  "prompt": "A studio photograph of a blue ceramic teapot on a warm linen background",
  "aspectRatio": "1:1",
  "size": "1024x1024",
  "imageCount": 1
}
```

## Create And Retrieve Flow

1. `run.mjs` calls `generations.images.textToImage` once with `input.body`, and a generated or
   supplied idempotency key.
2. It reads `result.generation.id`. It then calls `generations.retrieve` with
   `input.path.generationId` every `intervalSeconds` until the generation settles or the polling
   budget ends.
3. `succeeded`, `failed`, `canceled`, and `requires_action` are settled. `queued` and `running`
   continue polling. No other status is accepted as a wait state.
4. On `succeeded`, it calls `generations.results.list` with `input.path.generationId` and a
   `pageSize` of 100, following `pageInfo.nextCursor` until `hasMore` is false.
5. A resume invocation is `node scripts/retrieve.mjs` with
   `{"generationId":"<id>","poll":{"timeoutSeconds":120}}`. It calls the same retrieve and result
   operations and never calls the create operation.

The read operations use generated SDK query names (`cursor`, `pageSize`) under `input.query`.
They never send an idempotency key.

## Normalized Success Result

`status: "ok"` means the protocol call produced this normalized generation result:

```json
{
  "generationId": "<id>",
  "operationId": "generations.images.textToImage",
  "status": "succeeded",
  "terminal": true,
  "completed": true,
  "requiresUserAction": false,
  "idempotencyKey": "<the create key>",
  "results": [
    {
      "id": "<result id>",
      "resultType": "image",
      "assetId": null,
      "driveNodeId": null,
      "url": "https://...",
      "kind": "image",
      "contentType": "image/png",
      "width": 1024,
      "height": 1024,
      "durationMs": null
    }
  ]
}
```

`result.results` is built only from service result entries. `url` prefers the resource snapshot's
public URL, canonical URL, or URI, then the Drive URI. A missing URL is represented as `null` and
is not a delivered image. Internal user, tenant, and organization identifiers are not returned.

A still-running job returns `status: "unavailable"`, code `generation.still_running`,
`retryable: true`, and `details.generationId`. Resume with `retrieve.mjs`; never create again.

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

The script also returns `failed` with `generation.failed`, `generation.canceled`,
`generation.no_results`, or a validation/result-shape code. None of these authorizes a second create
without a new user action.
