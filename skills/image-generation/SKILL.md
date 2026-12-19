---
name: image-generation
description: "Use when the user asks to generate one or more new images from text, including a single image, icon, poster, product scene, or a consistent image series."
owner: "sdkwork-generations"
module: "sdkwork-generations"
standards: AGENT_SKILLS_SPEC.md, SKILL_CAPABILITY_PROTOCOL_SPEC.md, MEDIA_RESOURCE_SPEC.md, PRIVACY_SPEC.md
---

# Image Generation

Generate new images through the `sdkwork-generations` application API. This skill owns the
text-to-image outcome: it turns the request into one confirmed generation spec, calls the owning
operation through the runtime capability bridge, waits for settlement, and returns only results
reported by the service.

## When to use

Use this skill when the user asks for one or more new images from a description:

- a single image, illustration, poster, icon, product scene, or game asset;
- several variants from one prompt;
- the first anchor image of a series whose later pieces need reference-image consistency.

Do not use this skill for:

- editing or restyling a supplied image — use `image-editing`;
- video, speech, music, or sound effects;
- pixel-preserving operations such as upscaling, denoising, background removal, or restoration;
- prompt writing with no generation request.

## Inputs

- The user's description and deliverable count.
- Batch settings already fixed by the user: aspect ratio, pixel size, quality, and reproducibility
  seed. Omit unspecified fields and let the service choose its defaults.
- `references/request-contract.md` for the exact JSON input, operation binding, polling, and output.
- `scripts/run.mjs` to create and wait; `scripts/retrieve.mjs` to continue an existing generation.
- A runtime capability bridge exposed as `sdkwork-capability` or named by
  `SDKWORK_CAPABILITY_BIN`.

## Workflow

1. Treat a request to change supplied images as `image-editing`, and a request for motion as
   `video-generation`.
2. Before a paid batch, resolve the deliverables in one confirmation when the count or output spec
   is ambiguous. State what is produced and the fixed size, ratio, count, and any reference role.
3. Build the JSON input described in `references/request-contract.md`. Include only fields the
   user fixed or the workflow needs. Never invent a vendor or model id.
4. Run `node scripts/run.mjs` with that JSON on standard input. Keep the returned or supplied
   `idempotencyKey` until the logical creation is resolved.
5. Read the response `status`. On `ok`, continue only when `result.completed` is true. When
   `result.terminal` is true and `result.requiresUserAction` is true, report the requested user
   action; do not create another image. When the service is still running, run
   `node scripts/retrieve.mjs` with `{"generationId":"..."}` and the same polling policy. Never
   submit the create request again just to check progress.
6. For non-`ok` statuses, stop dependent work and report the typed outcome. `auth-required`,
   `consent-required`, and `context-required` belong to the runtime's existing application flow;
   do not collect credentials or choose an account.
7. Review the returned images against the confirmed subject, count, ratio, and on-image copy. Report
   only returned result URLs; a prompt is not an image.

## Rules

- Follow `SKILL_CAPABILITY_PROTOCOL_SPEC.md`: invoke only the owning app-api operations through the
  capability bridge. Do not write a login, token, raw HTTP, account-selection, or payer path.
- The only mapped operations are `generations.images.textToImage`, `generations.retrieve`, and
  `generations.results.list`; the exact request and result mapping is in
  `references/request-contract.md`.
- A new user action gets a new idempotency key. A retry, resumed wait, or post-refresh replay of the
  same action reuses the original key. Do not turn an unknown create outcome into a second image.
- Preserve the user's subject, count, aspect ratio, size, copy, and language. Do not add extra
  images, silently change a format, or treat a copied caption as a visual style.
- Generated media is governed by `MEDIA_RESOURCE_SPEC.md`; do not strip or misrepresent its
  provenance. Minimize personal data by not uploading or quoting user materials the task does not
  need, per `PRIVACY_SPEC.md`.
- The skill has no provider credential and may not switch provider or endpoint after a failure.
  Provider and model fields, when supplied, belong only to the documented request body.
- User-facing copy does not expose internal generation ids, vendor slugs, model ids, or queue
  mechanics. Keep ids available to yourself only for a required retrieve or status report.
- Do not auto-retry a rejected or failed generation as a new action. Ask what to change first.

## Verification

Repository maintenance, from the repository root:

```bash
node ../sdkwork-specs/tools/check-agent-skills.mjs --root .
```

A completed invocation satisfies all of these:

- the response has a matching `protocolVersion` and `requestId`;
- `status` is `ok`, `result.completed` is true, and every delivered URL came from `result.results`;
- the returned generation id is the one retrieved, not a second created generation;
- the delivered count and settings match the confirmed batch, or the discrepancy is reported.

## Output

Report the confirmed deliverable set, accepted prompt, actual count, returned result URLs and their
reported dimensions, and any piece that missed the brief. Keep intermediate generation ids only for
continuation. Leave no repository artifacts; generation records and media remain in the service.
