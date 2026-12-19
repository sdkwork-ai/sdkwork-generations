---
name: image-editing
description: "Use when the user asks to edit, restyle, composite, or derive a new image from supplied reference images while preserving declared subject or style constraints."
owner: "sdkwork-generations"
module: "sdkwork-generations"
standards: AGENT_SKILLS_SPEC.md, SKILL_CAPABILITY_PROTOCOL_SPEC.md, MEDIA_RESOURCE_SPEC.md, PRIVACY_SPEC.md
---

# Image Editing

Produce a new image from supplied reference images through the `sdkwork-generations` application
API. This skill owns generative editing: the reference images and the requested change are explicit
inputs, and the runtime capability bridge performs the authenticated operation.

## When to use

Use this skill when the user supplies one or more images and asks to:

- change a scene, background, composition, lighting, or style;
- replace, add, or remove a described element while preserving declared invariants;
- derive a variant or a consistent new piece from an accepted anchor image;
- combine reference images whose subject, style, or composition roles are stated.

Do not use this skill for:

- a new image with no supplied reference — use `image-generation`;
- changing a clip over time — use `video-generation`;
- pixel-preserving processing such as cropping, denoising, upscaling, restoration, background
  removal, or text/watermark erasure without regenerating the image;
- a request whose reference images are unavailable: report the missing input instead of inventing
  a reference.

## Inputs

- The user's change request.
- One or more reference image URLs in the order the user supplied them, with each role stated when
  more than one reference has a different job.
- Batch settings already fixed by the user: aspect ratio, pixel size, count, quality, seed, model,
  and vendor where applicable. Omit fields the user did not fix.
- `references/request-contract.md` for the exact JSON input, operation binding, reference mapping,
  polling, and output.
- `scripts/run.mjs` to edit and wait; `scripts/retrieve.mjs` to continue an existing generation.
- A runtime capability bridge exposed as `sdkwork-capability` or named by
  `SDKWORK_CAPABILITY_BIN`.

## Workflow

1. Confirm that the references are the ones the user intends to use. A text description is not a
   substitute for a reference image, and an earlier chat mention is not a URL.
2. State the change, the invariants to preserve, the references and their roles, and the confirmed
   batch settings. Ask once when a material input is missing.
3. Build the JSON input in `references/request-contract.md`: `prompt`, ordered `referenceImages`,
   and only the fixed optional settings. The script maps each URL to the application API's
   reference-image entry.
4. Run `node scripts/run.mjs` with that JSON on standard input. Preserve the idempotency key across
   retries of the same logical edit.
5. Interpret `status` exactly as the protocol defines. On `ok`, continue only when
   `result.completed` is true. If the generation is still running, call `scripts/retrieve.mjs`
   with the returned `generationId`; never submit the edit again.
6. For `requiresUserAction`, report the requested action. For every other non-`ok` status, stop the
   dependent edit and let the runtime own sign-in, consent, context, balance, or permission flows.
7. Review the returned image against the requested change and every declared invariant. Report only
   returned result URLs. If an invariant was not met, report the miss rather than describing the
   prompt as a success.

## Rules

- Follow `SKILL_CAPABILITY_PROTOCOL_SPEC.md`: this skill uses only the owning app-api operations
  through the capability bridge and contains no login, token, protected HTTP, account, or payer
  logic.
- The mapped operations are `generations.images.imageEdit`, `generations.retrieve`, and
  `generations.results.list`, with fields defined in `references/request-contract.md`.
- Preserve reference order and every reference the user supplied. Do not silently drop, sample, or
  substitute references. State reference roles in the prompt when they differ.
- Keep the user's fixed subject, color, text, shape, proportion, language, and other invariants;
  change only the declared aspects. A missing reference or unreadable invariant is a reason to ask,
  not to form a narrower input.
- A new edit gets a new idempotency key. A retry or post-refresh replay of the same edit reuses the
  original key. An unknown create outcome is reported, never resubmitted as a new action.
- Follow `MEDIA_RESOURCE_SPEC.md` for AI provenance and do not misrepresent generated media.
  Minimize personal data and do not infer sensitive identity from references, per `PRIVACY_SPEC.md`.
- Do not expose vendor slugs, internal model ids, generation ids, or queue mechanics in user-facing
  copy. Do not select a different provider after a failure.

## Verification

Repository maintenance, from the repository root:

```bash
node ../sdkwork-specs/tools/check-agent-skills.mjs --root .
```

A completed invocation satisfies all of these:

- the response has a matching `protocolVersion` and `requestId`;
- `status` is `ok`, `result.completed` is true, and every URL comes from `result.results`;
- the retrieved generation id is the original id returned by the edit call;
- the result preserves every declared invariant and includes the change the user requested, or the
  discrepancy is explicitly reported.

## Output

Report the confirmed change, referenced materials and roles, accepted prompt, actual result count
and dimensions, one URL per result, and the per-image verdict. Keep generation ids only for a
required continuation. Leave no repository artifacts.
