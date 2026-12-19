---
name: generations-image-generation
description: Use when a request produces or edits a static image through SDKWork Generations — a single image, a variant derived from supplied references, a coherent series, or an e-commerce detail module set — to fix the deliverable set and its specs with the user, build one prompt per request, map the aspect ratio and size, carry references and anchors, run the executable Generations app-api workflow, and review each result before delivery.
license: AGPL-3.0-or-later
owner: sdkwork-generations
module: sdkwork-generations
standards: AGENT_SKILLS_SPEC.md, MEDIA_RESOURCE_SPEC.md, PRIVACY_SPEC.md
---

# Generations Image Generation

The image decision layer over the SDKWork Generations service. It turns a request into one confirmed
deliverable set, one prompt per generation request, and reviewed results. It owns static image
generation and reference-image editing; video, speech, music, and pixel-preserving photo processing
are other capabilities.

Every `references/...` path in this skill resolves beside this `SKILL.md`: that directory is the
skill's own directory, which the skill catalog reports as an absolute path. An installed skill
resolves there, never against the session working directory. The `../sdkwork-specs/...` citations
in `Rules` and `Verification` are repository standards and maintenance commands; an installed copy
runs the workflow without reading them.

## When to use

Use this skill when the user asks for an image and the runtime exposes the Generations capability
bridge for `generations.images.textToImage`, `generations.images.imageEdit`,
`generations.retrieve`, and `generations.results.list`:

- a new image from a description, including a poster, illustration, app icon, product scene, or
  game asset;
- an edit, variant, restyle, composite, or new scene built from one or more supplied images;
- a set that must read as one series: the same character, product, or subject identity, or one
  unified style across several deliverables;
- an e-commerce detail page or Amazon A+ module stack assembled from one product base image.

Do not use this skill for:

- motion, audio, or a mixed-media deliverable — the video, speech, and music tools own those;
- erasing text or a watermark, denoising, upscaling, restoration, portrait retouching, or matting a
  supplied photo — an image-processing capability owns those, and regenerating the picture
  destroys the pixels the user wants preserved;
- a brand identity system where one image is not the deliverable: a logo family, a mascot
  turnaround, or a full visual-identity package needs its own design workflow;
- prompt writing with no generation request;
- a runtime with no reachable Generations capability bridge — stop and report the missing capability
  instead of substituting a description or a placeholder graphic.

## Inputs

- The request: subject, action or state, environment, visual style, lighting and composition, mood,
  on-image copy, requested count, and the language or market the image is for.
- Reference images as publicly reachable URLs, in the order the user supplied them. Asset ids are
  accepted by the schema but are not resolved server-side yet: pass URLs, because an
  asset-id-only reference fails creation validation.
- A series anchor from an earlier turn: the accepted artifact URL together with the style
  description frozen beside it.
- The batch spec confirmed before generation: count, aspect ratio, pixel size, reference roles,
  language, and whether the batch is one piece or a set.
- Executable inputs: `scripts/run.mjs` takes `prompt` and optional `referenceImages` (ordered image
  URLs; a non-empty list selects `generations.images.imageEdit`, otherwise
  `generations.images.textToImage`), `vendor`, `model`, `size`, `aspectRatio`, `imageCount`,
  `quality`, `seed`, `conversationId`, `idempotencyKey`, and `poll`. `scripts/retrieve.mjs` takes
  `generationId` and `poll`.
- `references/request-contract.md` for the exact script fields, app-api operation mapping,
  idempotency, polling, and normalized output.
- `references/series-consistency.md`, beside this `SKILL.md`, when the deliverable is a set.
- `references/ecommerce-detail.md`, beside this `SKILL.md`, when the deliverable is an e-commerce
  detail page or Amazon A+ module stack.

## Workflow

1. Classify the request: single image, edit or derived image, series, e-commerce module set, app
   icon, or standalone poster/illustration. Re-classify when the user switches deliverable mid-
   conversation; the previous scene's rules do not transfer.
2. Read the matching reference from this skill's directory before planning. A series and an
   e-commerce module set are dependency chains, not independent images.
3. Fix the batch and ask once. State (a) what is produced and how many, (b) every spec fixed for
   this batch — aspect ratio, pixel size, count, quality, and any default you applied, and (c) the
   materials used, including every reference image and anchor, or that the batch is pure text-to-
   image. A spec belongs in the confirmation text, not only inside an option description. Wait for
   the answer; one confirmation covers the whole batch, and a rework, a scale-up, or a new batch
   needs a new confirmation.
4. Build one prompt per request:
   - a complete, detailed description passes through verbatim; do not expand it;
   - a vague request is filled along the dimensions the user left open: subject, action or state,
     environment, visual style, lighting and composition, color and mood, render detail;
   - attributes the user fixed — subject, color, count, gender, breed, copy — are never changed by
     enhancement; raise the conflict instead of deciding for the user;
   - with references, describe what changes, not the whole picture again;
   - write the exact pixel size into the prompt as well as into `size`, because a size written in
     the prompt is followed more reliably than a ratio argument alone.
5. Map the spec to the script fields: `aspectRatio` from `1:1`, `4:3`, `3:4`, `16:9`, `9:16`,
   `3:2`, `2:3`; `size` as `WxH`; `imageCount` as the confirmed count; `quality` only when the
   vendor supports it; `seed` only when reproducibility or a deliberate variation is wanted;
   `referenceImages` with one URL per image in user-visible order. When the user named no ratio,
   infer it from the composition: a portrait or vertical subject takes a portrait frame, a
   landscape or wide scene takes a landscape frame, and everything else takes a square. A scene
   that fixes an exact size wins over the inference and that size goes into every prompt.
6. For a set, follow `references/series-consistency.md` beside this `SKILL.md`: produce the anchor
   first, get it accepted, then derive each remaining piece from the anchor as a reference image,
   one request per semantic role, in sequence. Do not fan out independent text-to-image requests
   for a set.
7. Run `node scripts/run.mjs` with one JSON object on standard input for each prompt. The script
   makes one create call through the runtime capability bridge and waits for settlement using the
   returned `generationId`. When it reports `generation.still_running`, run
   `node scripts/retrieve.mjs` with the same `generationId`; never resubmit the prompt. Read the
   returned `status`, `completed`, and `results` before reviewing.
8. Review each result from the returned image, not from the prompt: the named subject and elements
   are present, the actual size matches the confirmed spec, no specification text is rendered, and
   on-image copy is readable at display size. Review a set for frame uniformity, preserved
   invariants, series consistency, and near-duplicate images.
9. Report the accepted prompt per semantic role, the delivered count and actual size, one URL per
   result, and the per-image and set verdicts. Report a piece that missed its brief; whether to
   redo it is the user's decision.

## Rules

- The package follows `../sdkwork-specs/AGENT_SKILLS_SPEC.md`; this page records only the
  workflow.
- Follow `../sdkwork-specs/MEDIA_RESOURCE_SPEC.md` §9: generated media carries AI provenance —
  provider, model, prompt record — where the service records it. Never strip, hide, or
  misrepresent it.
- `specs/component.spec.json` `integration.assetsPolicy` is the persistence contract: successful
  media is auto-saved to the assets catalog when `auto_save_to_assets` is true, which is the
  configuration default. Do not invent a second persistence path, and do not present a local copy
  as the source of truth.
- Reference images travel only as URLs the user supplied or an earlier confirmed generation
  produced. Do not upload, re-host, or persist a user's reference image, and do not describe the
  identity of the people in it. `../sdkwork-specs/PRIVACY_SPEC.md` governs the minimization.
- Count discipline: the default is 1. Never add images the user did not ask for. "A few options"
  means variant mode — one shared style anchor, local differences between pieces. "A set", "series",
  or "matching" means set-consistent mode — one frozen core style description reused across pieces.
  When the signal is unclear, choose set-consistent.
- Frame lock: every piece in one set uses the same aspect ratio and size. A piece that drifted is
  regenerated, not accepted with an explanation.
- Reference images are hard constraints. Pass all of them; never silently drop, sample, or dedupe.
  Above the service's reference limit, state the limit and keep the first N in user-visible order,
  or ask which to keep.
- When references carry different jobs, say so in the prompt: image 1 subject reference, image 2
  style reference, image 3 composition reference.
- Keep the deliverable classes apart: an app icon is a square, single-focus system asset; a logo,
  mascot, or full visual-identity package belongs to a design workflow, not this one; a matched
  small-size UI icon set is out of scope. A carousel hero is not a detail-page module, and listing
  copy is a text deliverable.
- Visual quality baseline, unless a scene reference sets stricter rules: one primary focal subject
  per image; one deliberate composition — rule of thirds, centered product, diagonal motion, or
  frame-in-frame — carried through the whole image; a stated light direction and mood instead of
  "nice light"; a controlled background that serves the subject, free of noise and clutter that
  blurs at thumbnail size; restrained visible copy with deliberate negative space.
- A fidelity object keeps its shape, proportion, material, color, mark, and real on-image text;
  only scene, layout, annotation, and context change.
- A text description never substitutes for a reference image. "The previous one" or "that style"
  without the actual URL is not a reference, and a set built on it drifts.
- If a file cited from this skill's directory cannot be read, report the missing file and continue
  with the rules on this page; never invent the missing content.
- On-image text keeps its content, language, punctuation, and case exactly. Keep it short, well
  spaced, and high contrast. Never render specification text into the picture: color values, font
  names, field labels such as "title" or "subtitle", size annotations, grid lines, safe-area
  guides, structural notes, prompt fragments. Only copy meant for a viewer appears.
- Never retry a create blindly. After a timeout or an in-flight result, retrieve the original
  `generationId`. A transport failure that never returned an id is an unknown outcome and is
  reported, not retried as a new generation.
- Do not auto-redo a result the user rejected. Ask what to change first.
- Never fabricate a URL, a result, or a success. Without a non-null `results[].url` entry there is no delivered
  image.
- User-facing copy says "generate an image" and never exposes vendor slugs, model ids, operation names,
  generation ids, wait budgets, or queue mechanics. Answer in the user's language unless the
  request fixed another one.
- No secrets, no machine-absolute paths, and no generated output inside this skill package.

## Verification

Repository maintenance, from the repository root:

```bash
node ../sdkwork-specs/tools/check-agent-skills.mjs --root .
```

A completed generation satisfies all of these — this is the check an installed copy runs:

- every non-null `results[].url` entry is returned by the same `generationId` and belongs to the confirmed batch;
- the delivered count equals the confirmed count;
- each actual pixel size equals the confirmed aspect ratio and size;
- the prompt recorded for each semantic role is the prompt that produced the accepted result;
- a set has exactly one anchor, and every derived piece was generated with it as a reference image.

## Output

Report the confirmed deliverable set, the accepted prompt per semantic role, the delivered URLs
with their actual count and size, the per-image and set review verdicts, and every piece that
missed its brief. Leave no repository artifacts; generation records, results, and asset copies
persist in the service.
