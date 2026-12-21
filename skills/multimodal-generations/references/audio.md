# Audio Guidance

## Music

`music.generate` creates a track from a description or from supplied lyrics. State genre, mood,
tempo, instrumentation, and vocal intent when known. Use `lyrics` when the user supplies a lyric
text; otherwise describe the track in `prompt`. `isInstrumental` removes vocals only when the user
wants an instrumental. A title and tags are optional metadata, not a substitute for the musical
description. Preserve lyrics as supplied; do not silently rewrite their language or meaning.
When a consuming pipeline fixes the encoding, set `audioFormat`, `sampleRate`, or `audioBitrate`
for vendors that expose those controls; otherwise use the vendor default.

Music vendors settle differently. `suno` and `mureka` accept the work and settle asynchronously:
keep polling the same `generationId` and never start a second create because a poll timed out.
`minimax`, `elevenlabs`, and `stability_ai` finish in the create call; Stability answers audio
bytes and the result is a data URI. `tags`, `title`, `lyrics`, and encoding controls are
vendor-specific: for example Stability music rejects lyrics/tags/title, so omit those or pick the
vendor that owns them.

## Sound Effects

`soundEffect.generate` creates one short effect from a concrete description: source, action, space,
and character of the sound. Keep one source per effect, generate layers separately and combine them
only when requested. Mark ambience as a loop where appropriate, review clarity in the first second,
and keep duration within the requested value; a longer request is not a reason to create several
sounds. `responseFormat` is used only when the user or a consuming system
needs a specific format. Return the actual audio location; do not describe a sound that was not
returned.

Sound effects are vendor-routed. Pass `vendor` when the user or the chosen model names one:
`elevenlabs` and `stability_ai` answer in one call, while `kling` and `vidu` accept the work and
settle it asynchronously. A `queued` or `running` sound-effect generation is accepted work: keep
polling the same `generationId` with `scripts/retrieve.mjs` and never submit another create because
a poll timed out. A catalog `kuaishou` alias resolves to `kling`. `bytedance` and `runway`
sound-effect models have no wired sound-effect adapter yet; report that the vendor is not supported
instead of forcing the request onto the default vendor. Vendor-specific controls (for example
`loop` or `promptInfluence`) may be rejected by a vendor that does not expose them.

## Speech

`speech.generate` turns text into speech. Preserve the spoken text, language, names, and punctuation
unless the user asks for an edit. When the request names a vendor or model (`openai`, `elevenlabs`,
`volcengine`, `minimax`, `alibaba`, or `bytedance`), pass it through as `vendor`; do not force every
vendor onto the OpenAI speech default. Alibaba DashScope TTS and ByteDance Seed TTS both require a
real voice (send `voiceId` or `voice`): Alibaba answers an audio URL, ByteDance is a streaming
synthesizer whose base64 audio frames the service delivers as one complete audio file. Their
voice controls differ: Alibaba accepts `language` and ByteDance accepts `sampleRate`, while neither
supports `speed`, seed, or the ElevenLabs voice-tuning fields; omit unsupported controls.

When the user asks which providers, models, or voices are available, or wants help choosing one,
call `speech.options`. It returns `providers` (each with `vendor` and `models`), `voices`, and the
backend `defaults` (`vendor`, `model`, `voiceId`, `voiceCatalogKey`). It can be narrowed with
`vendor`, `model`, `q`, and `limit`; `includeDynamic` also exposes vendor-managed library markers.
A voice option is selectable only when `selectable` is true. Never send the
`_catalog_dynamic` placeholder as a voice id: it identifies a vendor-managed library, not a voice.
For a library or a custom/cloned voice, use the exact vendor-scoped voice id supplied by the user
or returned by the vendor, and keep the matching `vendor`; do not re-home a cloned voice onto a
different vendor.

Use `voice` and `speed` only when supplied or required by the destination; prefer `voiceId` for a
concrete vendor voice or cloned voice id. Do not invent a voice id. When the user did not specify a
provider, model, or voice, omit those fields: the service applies its backend-configured defaults,
also shown in `speech.options.defaults`. Do not substitute the first returned option for the
backend default. Show
the speakable script before or with audio, review pronunciation, and report the voice/settings so
the user can adjust them. Expand symbols and numbers into speakable forms, and split unusually
long copy at paragraph boundaries when the user requested and available execution tools can
assemble the chunks; do not claim automatic chunking or pitch/pause controls the service lacks.
Use `stability`, `similarity`, and `style` only when a target vendor exposes voice tuning; they are
vendor-specific settings, not universal quality controls.

## Audio Analysis

`audio.transcribe` and `audio.translate` accept one accessible audio URL. `language` is a hint, not a
promise about detection. The returned text is the deliverable; it can arrive in
`results[].previewText` with no media URL. Do not fabricate a transcript from silence, a prompt, or a
filename. Translation is to the service's target language; do not label a translation as a
transcript or claim a language it did not return.

Never infer identity or other sensitive attributes from a voice. Do not expose an unreviewed
transcript or private audio URL beyond the user who supplied it. If the service returns an error,
report that error's typed status rather than guessing a replacement result.
