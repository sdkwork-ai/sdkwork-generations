# Repository Skills

Repository-wide agent skills for `sdkwork-generations` live under `skills/<skill-name>/SKILL.md`
and follow `../AGENT_SKILLS_SPEC.md`.

This file is the declaration index required by the standard: it cites the standard and lists every
skill with its trigger and relative path. It does not copy skill bodies.

| Skill | Use when | Path |
|---|---|---|
| `multimodal-generations` | Use when the user asks to generate, transform, inspect, or manage images, video, music, sound effects, speech, audio transcripts, or generation costs through SDKWork Generations. | `multimodal-generations/SKILL.md` |

`multimodal-generations` is the single product entry for every SDKWork Generations capability.
Its modality guidance under `references/` is loaded on demand; do not add a separate skill for a
modality, creative deliverable, or generation action.

Verify the container from the repository root:

```bash
node ../sdkwork-specs/tools/check-agent-skills.mjs --root .
```

Local-only working notes stay under `.sdkwork/` (`.sdkwork/local/`, `.sdkwork/plugins/`). Skills do
not live there; `.sdkwork/skills/` is retired.
