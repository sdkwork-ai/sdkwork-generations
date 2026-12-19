---
name: video-generation
description: "Use when the user asks to generate a new video from text or a supplied image, with optional first and last frame references."
owner: "sdkwork-generations"
module: "sdkwork-generations"
standards: AGENT_SKILLS_SPEC.md, SKILL_CAPABILITY_PROTOCOL_SPEC.md, MEDIA_RESOURCE_SPEC.md, PRIVACY_SPEC.md
---

# Video Generation

Generate a new video through the `sdkwork-generations` application API. The same outcome uses
text-to-video when no image is supplied and image-to-video when a first-frame reference is supplied;
the script chooses the declared operation from that input, not from a model guess about a provider.

## When to use

Use this skill when the user asks for a new video from:

- a written scene, action, camera treatment, mood, or duration;
- a supplied first-frame image, optionally with a last-frame image for a guided transition.

Do not use this skill for:

- extending or editing an existing video, motion transfer, a digital-human avatar, or an image;
- a still image — use `image-generation` or `image-editing`;
- audio-only or music deliverables.

## Inputs

- The scene or motion description.
- Optional first-frame image URL or ordered image URLs. If more than one is supplied, state each
  role and keep the user's order.
- Optional `lastFrame` URL when a first and last frame are both supplied.
- Requested duration in seconds, aspect ratio, resolution, mode, negative prompt, guidance scale,
  seed, model, and vendor only when fixed by the user.
- `references/request-contract.md` for the exact JSON input, operation selection, polling, and
  output.
- `scripts/run.mjs` to create and wait; `scripts/retrieve.mjs` to continue an existing generation.
- A runtime capability bridge exposed as `sdkwork-capability` or named by
  `SDKWORK_CAPABILITY_BIN`.

## Workflow

1. Classify the outcome as video generation and collect the scene and any frames. A `lastFrame`
   without a first-frame `referenceImages` entry is invalid.
2. Confirm material batch choices before a paid generation: what is produced, duration, aspect
   ratio, resolution, and which frame is first or last. Do not invent a vendor, model, or provider
   capability.
3. Build the JSON input from `references/request-contract.md`. The script calls
   `generations.videos.textToVideo` when `referenceImages` is absent or empty and
   `generations.videos.imageToVideo` otherwise.
4. Run `node scripts/run.mjs` with the JSON on standard input. Preserve the idempotency key across
   retries of the same logical generation.
5. Interpret `status`. Continue only when `result.completed` is true on `ok`. If queued or running
   past the wait budget, call `node scripts/retrieve.mjs` with the returned `generationId` and do
   not create another video. Report `requiresUserAction` without creating a replacement.
6. Stop dependent work on every non-`ok` status. The runtime owns existing sign-in, consent,
   context, balance, and permission flows.
7. Review the returned clip against the prompt, requested frames, duration, and actual dimensions.
   Report only returned result URLs and the service-reported fields.

## Rules

- Follow `SKILL_CAPABILITY_PROTOCOL_SPEC.md`: use only owning app-api operations through the
  runtime capability bridge; never add a login, token, raw HTTP, account, or payer path.
- The mapped operations are `generations.videos.textToVideo`,
  `generations.videos.imageToVideo`, `generations.retrieve`, and `generations.results.list`.
  `videoExtend`, avatar, and motion-mimicry are not this skill's operations.
- Preserve the user's scene, camera intent, duration, aspect ratio, and frame order. Do not change a
  fixed setting to fit a guessed provider.
- A supplied frame is a constraint, not a prompt suggestion. Do not upload or re-host a reference
  image; pass only the user-supplied URL through the documented field. Minimize personal data and
  do not infer sensitive identity, per `PRIVACY_SPEC.md`.
- A new video action gets a new idempotency key. Retries, resumed waits, and post-refresh replays of
  the same action reuse the original key. An unknown create outcome is reported rather than
  resubmitted.
- Keep AI provenance intact as required by `MEDIA_RESOURCE_SPEC.md`. Do not expose vendor slugs,
  internal model ids, generation ids, or queue mechanics in user-facing copy.
- Do not auto-create a replacement after a failed or rejected clip. Ask what to change.

## Verification

Repository maintenance, from the repository root:

```bash
node ../sdkwork-specs/tools/check-agent-skills.mjs --root .
```

A completed invocation satisfies all of these:

- the response has a matching `protocolVersion` and `requestId`;
- `status` is `ok`, `result.completed` is true, and every delivered URL comes from
  `result.results`;
- text-only input used `generations.videos.textToVideo`; image input used
  `generations.videos.imageToVideo`;
- the returned generation id is the original one, and the clip matches the confirmed duration,
  aspect ratio, frames, and content or the discrepancies are reported.

## Output

Report the confirmed scene and settings, whether the service used text or a reference frame, the
actual result count and reported media properties, one URL per result, and any missed brief. Keep
generation ids only for continuation. Leave no repository artifacts.
