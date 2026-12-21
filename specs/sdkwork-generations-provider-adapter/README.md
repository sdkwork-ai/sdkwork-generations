# sdkwork-generations-provider-adapter

Vendor adapters that dispatch generation commands to external AI services through the generated
CloudRouter Rust SDK (`cloudrouter_open_sdk::SdkworkAiClient`). One `GenerationProvider` per
modality (image, video, music, voice, sfx), with vendor-specific surfaces behind each adapter.

## Wired vendor surfaces

- **Image**: OpenAI-compatible generations/edits, Google Gemini image (`nano-banana`), Vidu
  reference-to-image, Kling image, Volcengine/Jimeng image, ByteDance Seedream (synchronous
  OpenAI-style `data` envelope), MiniMax Image-01, Alibaba DashScope
  Wanx (asynchronous task), Black Forest Labs FLUX (`flux-{model}`, `/get_result` poll), Runway
  text-to-image (task poll), Stability AI Stable Image (synchronous JSON base64), xAI Grok Imagine
  generations and edits, Zhipu CogView.
- **Video**: OpenAI Sora, Google Veo (long-running operation), Kling video/avatar/motion control,
  Vidu text/image/reference/start-end video and motion template, Volcengine/Jimeng and ByteDance
  Seedance content tasks, Alibaba Wan/HappyWan (task poll), Black Forest Labs FLUX 3 video
  (`/get_result` poll), Luma Dream Machine, MiniMax video (task query then file retrieve), PixVerse
  text-to-video, Runway text/image-to-video, xAI Grok Imagine generation and extension, Zhipu
  CogVideoX.
- **Music**: Suno and Mureka task-style generation; MiniMax and ElevenLabs synchronous audio;
  Stability AI Stable Audio (synchronous bytes; `-sfx` catalog model maps to the wire enum).
- **Voice**: OpenAI, ElevenLabs, Volcengine/Jimeng, MiniMax, Alibaba DashScope TTS and ByteDance
  Seed TTS speech synthesis; OpenAI-compatible transcription/translation. Seed TTS answers NDJSON
  frames; the gateway joins the base64 audio frames into one file. `bytedance` is its own
  provider across image (Seedream), video (Seedance) and speech (Seed TTS); `volcengine`/`jimeng`
  remain separate surfaces, and `bytedance` voices stay on the `bytedance` speech provider.
- **Sound effects**: ElevenLabs sound generation (synchronous URL), Kling and Vidu text-to-audio
  (asynchronous tasks), and Stability AI Stable Audio (synchronous bytes surfaced as an audio data
  URI). Catalog sound-effect models for `bytedance` and `runway` have no CloudRouter audio
  surface and are rejected as unsupported instead of falling back to the modality default; the
  `kuaishou` catalog alias resolves to `kling`.
- **Poster**: the skill's poster workflow composes the image actions; there is no separate poster
  modality or vendor surface.

## Async create and query contract

Some vendors return a task identifier from create and expose the result only through a query
endpoint. The adapter persists the resolved vendor in `source_provider` and the task identifier in
`source_job_id`, then `GenerationProvider::retrieve` polls the matching vendor query surface:
Kling image/video/audio, Vidu image/video/audio, OpenAI video, Google Veo operation,
Volcengine/Jimeng video, ByteDance Seedance video, Suno, Mureka, Alibaba image/video, Black Forest Labs image/video, Runway
image/video, Luma Dream Machine, MiniMax video, PixVerse, xAI video and Zhipu video. Synchronous
vendors (OpenAI/Gemini/MiniMax/Volcengine image, Stability AI image, xAI/Zhipu image,
MiniMax/ElevenLabs/Stability AI music, speech, and ElevenLabs/Stability AI sound effects) finish
in dispatch.

Query calls bind the same caller dual tokens as dispatch (`Authorization: Bearer` + `Access-Token`,
no process API key fallback) and use the shared HTTP service registry target. Query responses map
vendor terminal states (`succeeded`/`success`/`succeed`, `failed`, `canceled`, queued/running) into
the generation status and keep polling identically on a pending task. Vendor error codes/messages
are surfaced in the timeline; a terminal success without returned media fails instead of reporting
an empty success. See `APP_SDK_INTEGRATION_SPEC.md` section 5.2.1 and 5.2.3 for the caller and
registry rules.

A create that answers a pending task without a task id cannot ever be queried, so it fails the
command with a provider error instead of persisting a forever-`running` record. The same rule
applies to every task-style vendor: if a vendor's create shape changes, the regression matrix
(`tests/async_vendor_retrieve_matrix.rs`) and the vendor surface coverage matrix
(`tests/vendor_surface_coverage.rs`) fail before a stuck generation can reach users.

The async task poll also depends on CloudRouter landing the query on the account that created the
task. Media task creates store a sticky binding for the generated task id (`video_task`,
`image_task`, `audio_task`, `music_task`) and CloudRouter task-query routes resolve the shared
`task` alias binding; OpenAI video reads and content delivery look up the `video` object binding.
A task created before bindings were recorded falls back to regular account routing rather than
failing the poll.

## Speech voice catalog and backend defaults

`CloudRouterSpeechCatalog` reads `GET /v1/audio/voices` from `sdkwork-cloudrouter`. That endpoint
projects the models voice catalog into the OpenAI voice-list envelope and adds `metadata` for every
voice: `catalogKey`, `vendorCode`, `voiceId`, `voiceKind`, `provisioningMode`, `boundModels`,
`defaultForModels`, `selectable`, and `dynamicLibrary`. It is the catalog query surface for speech
providers, models, voices and vendor-managed/cloned voice libraries; Cloud Router keeps the POST
voice management route on its upstream path.

The Generations app API exposes the same ownership through
`GET /app/v3/api/generations/voice/options` (`generations.voice.options`). Providers, models,
voices and `defaults` are returned together; `selectable:false` entries such as
`_catalog_dynamic` identify a vendor library and must never be sent as a wire voice id. A
selectable voice may be a built-in or a catalog `cloned` voice; use its `voiceId` with the matching
`vendor`. A caller-supplied cloned/custom voice id is forwarded to that vendor without remapping.

Backend defaults are environment settings shared by the provider adapter and the options endpoint:

- `GENERATIONS_VOICE_DEFAULT_VENDOR` (default `openai`) selects the speech provider.
- `GENERATIONS_VOICE_DEFAULT_MODEL` overrides the per-vendor default model.
- `GENERATIONS_VOICE_DEFAULT_VOICE_ID` (alias `GENERATIONS_VOICE_DEFAULT_VOICE`) selects a
  built-in or cloned voice id; when absent the catalog default for the chosen model is used.

When the user omits `vendor`, `model`, `voice`, or `voiceId`, the adapter leaves the value unset
until dispatch and uses these backend values (or the vendor's existing hard-coded fallback). An
explicit user choice always wins. The options endpoint reports the resolved values so a skill can
ask the user to choose, but it must not replace a missing choice with the first returned option.
