# Repository Skills

Repository-wide agent skills for `sdkwork-generations` live under `skills/<skill-name>/SKILL.md`
and follow `../AGENT_SKILLS_SPEC.md`.

This file is the declaration index required by the standard: it cites the standard and lists every
skill with its trigger and relative path. It does not copy skill bodies.

| Skill | Use when | Path |
|---|---|---|
| `generations-image-generation` | A request produces or edits a static image through the Generations MCP image tools — a single image, a reference-derived variant, a coherent series, or an e-commerce detail module set. | `generations-image-generation/SKILL.md` |
| `image-generation` | Use when the user asks to generate one or more new images from text, including a single image, an icon, poster, product scene, or a consistent image series. | `image-generation/SKILL.md` |
| `image-editing` | Use when the user asks to edit, restyle, composite, or derive a new image from supplied reference images while preserving declared subject or style constraints. | `image-editing/SKILL.md` |
| `video-generation` | Use when the user asks to generate a new video from text or a supplied image, with optional first and last frame references. | `video-generation/SKILL.md` |
| `multimodal-generations` | Use when the user asks to generate or transform images, video, music, sound effects, speech, or audio transcripts through SDKWork Generations. | `multimodal-generations/SKILL.md` |

`generations-image-generation` is the existing advanced series and e-commerce workflow. Its
executable path now uses the same owning app-api operations as the generic image skills. Keep it
for compatibility until a governed retirement, and prefer `image-generation` or `image-editing`
for new work.

Verify the container from the repository root:

```bash
node ../sdkwork-specs/tools/check-agent-skills.mjs --root .
```

Local-only working notes stay under `.sdkwork/` (`.sdkwork/local/`, `.sdkwork/plugins/`). Skills do
not live there; `.sdkwork/skills/` is retired.
