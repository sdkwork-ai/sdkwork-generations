# sdkwork-generations-provider-adapter

Vendor adapters that dispatch generation commands to external AI services through the generated
CloudRouter Rust SDK (`cloudrouter_open_sdk::SdkworkAiClient`). One `GenerationProvider` per
modality (image, video, music, voice, sfx), with vendor-specific surfaces behind each adapter.

## Wired vendor surfaces

- **Image**: OpenAI-compatible generations/edits, Google Gemini image (`nano-banana`), Vidu
  reference-to-image, Kling image, Volcengine/Jimeng image, MiniMax Image-01.
- **Video**: OpenAI Sora, Google Veo (long-running operation), Kling video/avatar/motion control,
  Vidu text/image/reference/start-end video and motion template, Volcengine/Jimeng content tasks.
- **Music**: Suno and Mureka task-style generation; MiniMax and ElevenLabs synchronous audio.
- **Voice**: OpenAI, ElevenLabs, Volcengine/Jimeng and MiniMax speech synthesis; OpenAI-compatible
  transcription/translation.
- **Sound effects**: ElevenLabs sound generation.
- **Poster**: the skill's poster workflow composes the image actions; there is no separate poster
  modality or vendor surface.

## Async create and query contract

Some vendors return a task identifier from create and expose the result only through a query
endpoint. The adapter persists the resolved vendor in `source_provider` and the task identifier in
`source_job_id`, then `GenerationProvider::retrieve` polls the matching vendor query surface:
Kling image/video, Vidu image/video, OpenAI video, Google Veo operation, Volcengine/Jimeng video,
Suno and Mureka. Synchronous vendors (OpenAI/Gemini/MiniMax/Volcengine image, MiniMax/ElevenLabs
music, speech and SFX) finish in dispatch.

Query calls bind the same caller dual tokens as dispatch (`Authorization: Bearer` + `Access-Token`,
no process API key fallback) and use the shared HTTP service registry target. Query responses map
vendor terminal states (`succeeded`/`success`/`succeed`, `failed`, `canceled`, queued/running) into
the generation status and keep polling identically on a pending task. Vendor error codes/messages
are surfaced in the timeline; a terminal success without returned media fails instead of reporting
an empty success. See `APP_SDK_INTEGRATION_SPEC.md` section 5.2.1 and 5.2.3 for the caller and
registry rules.
