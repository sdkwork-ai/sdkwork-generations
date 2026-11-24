# Repository Skills

Repository-wide agent skills for `sdkwork-generations` live under `skills/<skill-name>/SKILL.md`
and follow `../AGENT_SKILLS_SPEC.md`.

This file is the declaration index required by the standard: it cites the standard and lists every
skill with its trigger and relative path. It does not copy skill bodies.

| Skill | Use when | Path |
|---|---|---|
| `generations-image-generation` | A request produces or edits a static image through the Generations MCP image tools — a single image, a reference-derived variant, a coherent series, or an e-commerce detail module set. | `generations-image-generation/SKILL.md` |

Verify the container from the repository root:

```bash
node ../sdkwork-specs/tools/check-agent-skills.mjs --root .
```

Local-only working notes stay under `.sdkwork/` (`.sdkwork/local/`, `.sdkwork/plugins/`). Skills do
not live there; `.sdkwork/skills/` is retired.
