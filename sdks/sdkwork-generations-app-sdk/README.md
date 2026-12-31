# sdkwork-generations-app-sdk

Domain: intelligence
Capability: generations
Package type: sdk-family
Status: standardized

This README is the SDKWork module entrypoint for `sdkwork-generations-app-sdk`. The machine-readable component contract is `specs/component.spec.json`; canonical standards are under `../../../sdkwork-specs/`.

## Public API

- `.`

## Required SDK Surface

- `SdkworkGenerationsAppClient`

## Configuration

Configuration keys, runtime entrypoints, and integration contracts are declared in `specs/component.spec.json`. Shared modules must receive configuration through typed bootstrap or service boundaries rather than reading host-local environment state directly.

## SaaS/Private/Local Behavior

This component follows the deployment and runtime rules referenced by its `canonicalSpecs` entries. SaaS, private, and local behavior must stay compatible with the relevant SDKWork specs before implementation changes are made.

## Security

Do not add secrets, live tokens, manual auth headers, or app-local credential handling to this module. Protected API and SDK access must use the generated SDK or approved service boundary declared in the component contract.

## Extension Points

Extension points are limited to public exports, runtime entrypoints, SDK clients, events, and config keys declared in `specs/component.spec.json`.

## Verification

- `pnpm test`

## Owner And Status

Owner and lifecycle status are tracked in `specs/component.spec.json`. Update that contract before changing public integration behavior.

<!-- sdkwork:sdk-docs:start -->
<!-- sdkwork-docs:hash=6aa71b0019e14add5ac6b6c24d726d0eb8adfdfb290040cccd86db099517f0eb template=1 -->
## SDK Capability Reference (Generated)

> Generated from `sdk-manifest.json`, `specs/component.spec.json`, and the family OpenAPI contract by `sdkwork-specs/tools/sync-sdk-docs.mjs`. Do not edit this block by hand; run the sync command after regenerating the SDK.

### Contract

| Fact | Value |
| --- | --- |
| Title | SDKWork Generations App API SDK |
| SDK family | `sdkwork-generations-app-sdk` |
| SDK owner | `sdkwork-generations` |
| API authority | `sdkwork-generations-app-api` |
| Surface | `app-api` |
| API prefix | `/app/v3/api` |
| Protocol | `http-openapi` |
| Auth | dual-token |
| Primary client | `SdkworkGenerationsAppClient` |
| License | `AGPL-3.0-or-later` |

### Resource Operations

| Resource | Action | HTTP | Auth | Call path | Summary |
| --- | --- | --- | --- | --- | --- |
| `generationsApi.generations` | `list` | `GET /app/v3/api/generations` | dual-token | `generationsApi.generations.list` | - |
| `generationsApi.generations.images` | `textToImage` | `POST /app/v3/api/generations/images/text_to_image` | dual-token | `generationsApi.generations.images.textToImage` | - |
| `generationsApi.generations.images` | `imageEdit` | `POST /app/v3/api/generations/images/image_edit` | dual-token | `generationsApi.generations.images.imageEdit` | - |
| `generationsApi.generations.videos` | `textToVideo` | `POST /app/v3/api/generations/videos/text_to_video` | dual-token | `generationsApi.generations.videos.textToVideo` | - |
| `generationsApi.generations.videos` | `imageToVideo` | `POST /app/v3/api/generations/videos/image_to_video` | dual-token | `generationsApi.generations.videos.imageToVideo` | - |
| `generationsApi.generations.videos` | `videoExtend` | `POST /app/v3/api/generations/videos/video_extend` | dual-token | `generationsApi.generations.videos.videoExtend` | - |
| `generationsApi.generations.videos` | `avatar` | `POST /app/v3/api/generations/videos/avatar` | dual-token | `generationsApi.generations.videos.avatar` | - |
| `generationsApi.generations.videos` | `motionMimicry` | `POST /app/v3/api/generations/videos/motion_mimicry` | dual-token | `generationsApi.generations.videos.motionMimicry` | - |
| `generationsApi.generations.music` | `textToMusic` | `POST /app/v3/api/generations/music/text_to_music` | dual-token | `generationsApi.generations.music.textToMusic` | - |
| `generationsApi.generations.music` | `lyricsToMusic` | `POST /app/v3/api/generations/music/lyrics_to_music` | dual-token | `generationsApi.generations.music.lyricsToMusic` | - |
| `generationsApi.generations.soundEffects` | `create` | `POST /app/v3/api/generations/sound_effects` | dual-token | `generationsApi.generations.soundEffects.create` | - |
| `generationsApi.generations.voice` | `speech` | `POST /app/v3/api/generations/voice/speech` | dual-token | `generationsApi.generations.voice.speech` | - |
| `generationsApi.generations.voice` | `transcription` | `POST /app/v3/api/generations/voice/transcription` | dual-token | `generationsApi.generations.voice.transcription` | - |
| `generationsApi.generations.voice` | `translation` | `POST /app/v3/api/generations/voice/translation` | dual-token | `generationsApi.generations.voice.translation` | - |
| `generationsApi.generations` | `retrieve` | `GET /app/v3/api/generations/{generationId}` | dual-token | `generationsApi.generations.retrieve` | - |
| `generationsApi.generations.results` | `list` | `GET /app/v3/api/generations/{generationId}/results` | dual-token | `generationsApi.generations.results.list` | - |
| `generationsApi.generations.timeline` | `list` | `GET /app/v3/api/generations/{generationId}/timeline` | dual-token | `generationsApi.generations.timeline.list` | - |
| `generationsApi.generations` | `cancel` | `POST /app/v3/api/generations/{generationId}/cancel` | dual-token | `generationsApi.generations.cancel` | - |
| `generationsApi.generations` | `retry` | `POST /app/v3/api/generations/{generationId}/retry` | dual-token | `generationsApi.generations.retry` | - |
| `generationsApi.generations` | `favorite` | `POST /app/v3/api/generations/{generationId}/favorite` | dual-token | `generationsApi.generations.favorite` | - |
| `generationsApi.generations.results` | `saveToAssets` | `POST /app/v3/api/generations/{generationId}/results/{resultId}/save_to_assets` | dual-token | `generationsApi.generations.results.saveToAssets` | - |
| `generationsApi.generations.pricing` | `estimate` | `POST /app/v3/api/generations/pricing/estimate` | dual-token | `generationsApi.generations.pricing.estimate` | Estimate generation credits. |
| `generationsApi.generations.voice` | `list` | `GET /app/v3/api/generations/voice/options` | dual-token | `generationsApi.generations.voice.list` | - |
| `generationsApi.generations.storagePreferences` | `retrieve` | `GET /app/v3/api/generations/preferences/storage` | dual-token | `generationsApi.generations.storagePreferences.retrieve` | Read the automatic Drive sync preference. |
| `generationsApi.generations.storagePreferences` | `update` | `PUT /app/v3/api/generations/preferences/storage` | dual-token | `generationsApi.generations.storagePreferences.update` | Switch automatic Drive sync on or off. |

### Language Packages

| Language | Package | Install | Workspace | Status |
| --- | --- | --- | --- | --- |
| TypeScript | `@sdkwork/generations-app-sdk` | `npm install @sdkwork/generations-app-sdk` | `sdkwork-generations-app-sdk-typescript` | materialized |
| Python | `sdkwork-generations-app-sdk` | `pip install sdkwork-generations-app-sdk` | `sdkwork-generations-app-sdk-python` | declared |
| Go | `github.com/sdkwork/sdkwork-generations-app-sdk` | `go get github.com/sdkwork/sdkwork-generations-app-sdk` | `sdkwork-generations-app-sdk-go` | declared |
| Java | `com.sdkwork:sdkwork-generations-app-sdk` | `mvn dependency:get -Dartifact=com.sdkwork:sdkwork-generations-app-sdk:LATEST` | `sdkwork-generations-app-sdk-java` | declared |
| Rust | `sdkwork-generations-app-sdk` | `cargo add sdkwork-generations-app-sdk` | `sdkwork-generations-app-sdk-rust` | declared |

### Dependency SDKs

| Dependency workspace | Role | API authority | API prefix | Packages |
| --- | --- | --- | --- | --- |
| `sdkwork-drive-app-sdk` | global-assets-and-drive-resource-capability | `sdkwork-drive.app` | `/app/v3/api` | go: github.com/sdkwork/sdkwork-drive-app-sdk; java: com.sdkwork:sdkwork-drive-app-sdk; python: sdkwork-drive-app-sdk; rust: sdkwork-drive-app-sdk; typescript... |
| `sdkwork-image-app-sdk` | image-generation-capability | `sdkwork-image-app-api` | `/app/v3/api` | go: github.com/sdkwork/sdkwork-image-app-sdk; java: com.sdkwork:sdkwork-image-app-sdk; python: sdkwork-image-app-sdk; rust: sdkwork-image-app-sdk; typescript... |
| `sdkwork-video-app-sdk` | video-generation-capability | `sdkwork-video-app-api` | `/app/v3/api` | go: github.com/sdkwork/sdkwork-video-app-sdk; java: com.sdkwork:sdkwork-video-app-sdk; python: sdkwork-video-app-sdk; rust: sdkwork-video-app-sdk; typescript... |
| `sdkwork-music-app-sdk` | music-generation-capability | `sdkwork-music-app-api` | `/app/v3/api` | go: github.com/sdkwork/sdkwork-music-app-sdk; java: com.sdkwork:sdkwork-music-app-sdk; python: sdkwork-music-app-sdk; rust: sdkwork-music-app-sdk; typescript... |
| `sdkwork-voice-app-sdk` | voice-and-sound-effect-generation-capability | `sdkwork-voice-app-api` | `/app/v3/api` | go: github.com/sdkwork/sdkwork-voice-app-sdk; java: com.sdkwork:sdkwork-voice-app-sdk; python: sdkwork-voice-app-sdk; rust: sdkwork-voice-app-sdk; typescript... |

### Agent And Machine Entrypoints

- [AGENTS.md](AGENTS.md) — agent integration guide
- [sdk-capabilities.json](sdk-capabilities.json) — machine-readable capability index
- [generations-app-sdk-integration/SKILL.md](skills/generations-app-sdk-integration/SKILL.md) — integration skill (declared in [skills/README.md](skills/README.md))
- Generated language READMEs: `sdkwork-generations-app-sdk-typescript/generated/server-openapi/README.md`

### Regenerate And Verify

Run from the repository root:

```bash
node sdks/sdkwork-generations-app-sdk/bin/generate-sdk.mjs
node ../sdkwork-specs/tools/sync-sdk-docs.mjs --repo .
node ../sdkwork-specs/tools/check-sdk-docs-standard.mjs --repo .
```

### License

`AGPL-3.0-or-later` — see repository [LICENSE](../../LICENSE).
<!-- sdkwork:sdk-docs:end -->
