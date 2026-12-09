# sdkwork-generations-mcp-service

Model Context Protocol adapter exposing generation capabilities to chat
agents as MCP tools, backed by the generations service and provider adapters.

| Tool | Surface |
|---|---|
| `generation.image.create` | text-to-image and image edit |
| `generation.image.retrieve` | wait/read an image generation |
| `generation.video.create` | text-to-video, image-to-video, video extend |
| `generation.video.avatar` | digital-human lip-sync (character image + audio or text) |
| `generation.video.motion` | motion mimicry (character image + motion reference video) |
| `generation.video.retrieve` | wait/read a video generation |
| `generation.speech.create` | text-to-speech |
| `generation.audio.transcribe` | speech-to-text |
| `generation.audio.translate` | speech-to-English text |
| `generation.music.create` | text-to-music and lyrics-to-music |
| `generation.music.retrieve` | wait/read a music generation |

The agent runtime exposes the same tool set as `mcp__generations__<tool>` and
reaches the generations app-api through the composition-root transport (an
in-process dispatch when the gateway mounts the surface, the shared service
registry otherwise), carrying the invoking user's dual tokens.
