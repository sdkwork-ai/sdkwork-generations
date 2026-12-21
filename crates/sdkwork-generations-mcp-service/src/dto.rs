//! Tool input/output DTOs for the generations MCP service.

use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Input for `generation.image.create`.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateImageInput {
    /// Text prompt describing the image to generate.
    pub prompt: String,
    /// Optional idempotency key; retries with the same key replay the same owned
    /// generation instead of dispatching a second billable task.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Vendor slug (`openai`, `nano-banana`/google, `vidu`, `kling`/kuaishou,
    /// `volcengine`/`jimeng`, `bytedance`/`seedream`, `minimax`, `alibaba`, `black_forest_labs`, `runway`,
    /// `stability_ai`, `xai`, or `zhipu`).
    #[serde(default)]
    pub vendor: Option<String>,
    /// Provider model id or catalog key.
    #[serde(default)]
    pub model: Option<String>,
    /// Requested image size, for example `1024x1024`.
    #[serde(default)]
    pub size: Option<String>,
    /// Requested aspect ratio, for example `1:1`.
    #[serde(default)]
    pub aspect_ratio: Option<String>,
    /// Requested resolution tier for vendors that expose one (for example
    /// `1K` or `2K`).
    #[serde(default)]
    pub resolution: Option<String>,
    /// Number of images to generate.
    #[serde(default)]
    pub image_count: Option<i64>,
    /// Requested quality tier when the vendor supports it.
    #[serde(default)]
    pub quality: Option<String>,
    /// Image style preset for text-to-image (for example `vivid`/`natural`).
    #[serde(default)]
    pub style: Option<String>,
    /// Vendor watermark toggle for text-to-image when the surface exposes one.
    #[serde(default)]
    pub watermark: Option<bool>,
    /// Reproducibility seed consumed by vendors that support one (Gemini
    /// image, Volcengine Seedream).
    #[serde(default)]
    pub seed: Option<i64>,
    /// Negative prompt steering the vendor away from content.
    #[serde(default)]
    pub negative_prompt: Option<String>,
    /// Optional public mask URL for a local image edit (marks the editable
    /// region under the vendor's mask convention).
    #[serde(default)]
    pub mask: Option<String>,
    /// Output background mode (`transparent`, `opaque`, or `auto`).
    #[serde(default)]
    pub background: Option<String>,
    /// Content-moderation level.
    #[serde(default)]
    pub moderation: Option<String>,
    /// Edit input fidelity preset (`low`, `high`, or `auto`).
    #[serde(default)]
    pub input_fidelity: Option<String>,
    /// Requested output format (`png`, `webp`, or `jpeg`).
    #[serde(default)]
    pub output_format: Option<String>,
    /// Vendor response representation, when the vendor distinguishes one.
    #[serde(default)]
    pub response_format: Option<String>,
    /// Reference image URLs (turns the command into an image edit).
    #[serde(default)]
    pub reference_images: Vec<String>,
    /// Asset ids of saved assets to reference (turns the command into an
    /// image edit). NOT resolved server-side yet: assetId-only references
    /// fail creation validation with guidance to pass URLs instead.
    #[serde(default)]
    pub reference_asset_ids: Vec<String>,
}

/// One role-tagged reference for video workflows.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaggedReferenceAsset {
    /// Reference role: `first_frame`, `last_frame`, `audio`, or `video`.
    pub role: String,
    /// Fetchable public URL for the role-tagged reference.
    pub url: String,
}

/// Input for `generation.video.create`.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateVideoInput {
    /// Text prompt describing the video to generate.
    pub prompt: String,
    /// Optional idempotency key; retries with the same key replay the same owned
    /// generation instead of dispatching a second billable task.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Vendor slug (`openai`, `nano-banana`, `kling`, `vidu`, `volcengine`/`jimeng`, `bytedance`/`seedance`,
    /// `alibaba`, `black_forest_labs`, `luma_ai`, `minimax`, `pixverse`, `runway`,
    /// `xai`, or `zhipu`).
    #[serde(default)]
    pub vendor: Option<String>,
    /// Provider model id or catalog key.
    #[serde(default)]
    pub model: Option<String>,
    /// Requested clip duration in seconds.
    #[serde(default)]
    pub duration_seconds: Option<i64>,
    /// Requested aspect ratio, for example `16:9`.
    #[serde(default)]
    pub aspect_ratio: Option<String>,
    /// Requested resolution, for example `1080p`.
    #[serde(default)]
    pub resolution: Option<String>,
    /// Reproducibility seed consumed by vendors that support one (Vidu).
    #[serde(default)]
    pub seed: Option<i64>,
    /// Negative prompt steering the vendor away from content (Kling).
    #[serde(default)]
    pub negative_prompt: Option<String>,
    /// Generation quality mode (Kling: `standard` / `pro`).
    #[serde(default)]
    pub mode: Option<String>,
    /// Prompt adherence scale (Kling cfg scale).
    #[serde(default)]
    pub cfg_scale: Option<f64>,
    /// Explicit video generation mode (for example `start_end_frame` or
    /// `reference_to_video`).
    #[serde(default)]
    pub generation_mode: Option<String>,
    /// Vendor watermark toggle when the surface exposes one.
    #[serde(default)]
    pub watermark: Option<bool>,
    /// Whether the vendor should return synchronized audio when supported.
    #[serde(default)]
    pub audio: Option<bool>,
    /// Reference image URLs (first frame for image-to-video).
    #[serde(default)]
    pub reference_images: Vec<String>,
    /// Asset ids of saved assets to reference (first frame for
    /// image-to-video). NOT resolved server-side yet: assetId-only
    /// references fail creation validation with guidance to pass URLs.
    #[serde(default)]
    pub reference_asset_ids: Vec<String>,
    /// Optional role-tagged references using `first_frame`, `last_frame`,
    /// `audio`, or `video`.
    #[serde(default)]
    pub reference_assets: Vec<TaggedReferenceAsset>,
    /// Tail frame image URL for start-end to video vendors.
    #[serde(default)]
    pub last_frame: Option<String>,
}

/// Input for `generation.video.extend`.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateVideoExtendInput {
    /// Prompt describing how the source clip should continue.
    pub prompt: String,
    /// Optional idempotency key for replay-safe extension requests.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Supplied source video URLs to extend.
    pub reference_videos: Vec<String>,
    /// Optional companion reference image URLs.
    #[serde(default)]
    pub reference_images: Vec<String>,
    /// Optional role-tagged references using `first_frame`, `last_frame`,
    /// `audio`, or `video`.
    #[serde(default)]
    pub reference_assets: Vec<TaggedReferenceAsset>,
    /// Vendor slug (`openai`, `nano-banana`, `kling`, `vidu`, `volcengine`/`jimeng`, `bytedance`/`seedance`,
    /// `alibaba`, `black_forest_labs`, `luma_ai`, `minimax`, `pixverse`, `runway`,
    /// `xai`, or `zhipu`).
    #[serde(default)]
    pub vendor: Option<String>,
    /// Provider model id or catalog key.
    #[serde(default)]
    pub model: Option<String>,
    /// Requested extension duration in seconds.
    #[serde(default)]
    pub duration_seconds: Option<i64>,
    /// Requested aspect ratio, for example `16:9`.
    #[serde(default)]
    pub aspect_ratio: Option<String>,
    /// Requested resolution, for example `1080p`.
    #[serde(default)]
    pub resolution: Option<String>,
    /// Reproducibility seed consumed by vendors that support one.
    #[serde(default)]
    pub seed: Option<i64>,
    /// Negative prompt steering the vendor away from content.
    #[serde(default)]
    pub negative_prompt: Option<String>,
    /// Generation quality mode.
    #[serde(default)]
    pub mode: Option<String>,
    /// Prompt adherence scale.
    #[serde(default)]
    pub cfg_scale: Option<f64>,
    /// Explicit video generation mode for the extension request.
    #[serde(default)]
    pub generation_mode: Option<String>,
    /// Vendor watermark toggle when the surface exposes one.
    #[serde(default)]
    pub watermark: Option<bool>,
    /// Whether the vendor should return synchronized audio when supported.
    #[serde(default)]
    pub audio: Option<bool>,
}

/// Input for `speech.options` (read-only; no filters).
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechOptionsInput {}

/// Result wrapper for the RMCP `generation.speech.options` tool.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SpeechOptionsToolOutput {
    /// Providers, models, voices and backend defaults.
    pub options: serde_json::Value,
}

/// Input for `generation.speech.create`.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SynthesizeSpeechInput {
    /// Optional idempotency key for replay-safe speech requests.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Text to synthesize.
    pub text: String,
    /// Vendor slug (`openai`, `elevenlabs`, `volcengine`, `jimeng`, `minimax`,
    /// `alibaba`, or `bytedance`).
    /// Absent resolves the modality default.
    #[serde(default)]
    pub vendor: Option<String>,
    /// Voice identifier when the vendor supports selection.
    #[serde(default)]
    pub voice: Option<String>,
    /// Vendor-specific voice id when the vendor requires one.
    #[serde(default)]
    pub voice_id: Option<String>,
    /// Language code for vendors that expose speech language (for example
    /// `en`); OpenAI and Volcengine speech reject it.
    #[serde(default)]
    pub language: Option<String>,
    /// Audio response format, for example `mp3` or `wav`.
    #[serde(default)]
    pub response_format: Option<String>,
    /// Speech speed multiplier.
    #[serde(default)]
    pub speed: Option<f64>,
    /// Voice stability, 0-1, for vendors that expose voice tuning.
    #[serde(default)]
    pub stability: Option<f64>,
    /// Voice similarity boost, 0-1, for vendors that expose voice tuning.
    #[serde(default)]
    pub similarity: Option<f64>,
    /// Voice style exaggeration, 0-1, for vendors that expose voice tuning.
    #[serde(default)]
    pub style: Option<f64>,
    /// Reproducibility seed for vendors that expose it (ElevenLabs speech).
    #[serde(default)]
    pub seed: Option<i64>,
    /// Provider speech model id.
    #[serde(default)]
    pub model: Option<String>,
}

/// Input for `generation.music.create`.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateMusicInput {
    /// Optional idempotency key for replay-safe music requests.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Music description prompt (or lyrics when `lyrics` is absent).
    pub prompt: String,
    /// Vendor slug (`suno`, `minimax`, `elevenlabs`, `mureka`, or `stability_ai`).
    /// Absent resolves the modality default.
    #[serde(default)]
    pub vendor: Option<String>,
    /// Style tags, for example `pop, upbeat`.
    #[serde(default)]
    pub tags: Option<String>,
    /// Track title.
    #[serde(default)]
    pub title: Option<String>,
    /// Explicit lyrics for lyrics-to-music generation.
    #[serde(default)]
    pub lyrics: Option<String>,
    /// Reference audio URL for vendors that support music-cover input
    /// (MiniMax); Suno rejects it.
    #[serde(default)]
    pub audio_url: Option<String>,
    /// Requested track duration in seconds.
    #[serde(default)]
    pub duration_seconds: Option<f64>,
    /// Negative tags to steer the vendor away from styles.
    #[serde(default)]
    pub negative_tags: Option<String>,
    /// Generate an instrumental track (no vocals) when the vendor supports it.
    #[serde(default)]
    pub is_instrumental: Option<bool>,
    /// Let the vendor optimize supplied lyrics when it supports it.
    #[serde(default)]
    pub lyrics_optimizer: Option<bool>,
    /// Output sample rate in Hz when the vendor exposes encoding controls.
    #[serde(default)]
    pub sample_rate: Option<i64>,
    /// Output audio bitrate when the vendor exposes encoding controls.
    #[serde(default)]
    pub audio_bitrate: Option<i64>,
    /// Output audio format such as `mp3` when the vendor exposes it.
    #[serde(default)]
    pub audio_format: Option<String>,
    /// Provider music model id.
    #[serde(default)]
    pub model: Option<String>,
}

/// Input for the sound-effect tool (`sound-effect.generate`).
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateSoundEffectInput {
    /// Optional idempotency key for replay-safe sound effect requests.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Natural-language description of the sound effect.
    pub prompt: String,
    /// Vendor slug (`elevenlabs`, `kling`, `vidu`, or `stability_ai`). Absent
    /// resolves the modality default.
    #[serde(default)]
    pub vendor: Option<String>,
    /// Sound-effect model id or Cloud Router catalog key.
    #[serde(default)]
    pub model: Option<String>,
    /// Requested duration in seconds. The curated tool schema names this
    /// argument `duration`; the alias keeps both wire spellings working.
    #[serde(default, alias = "duration")]
    pub duration_seconds: Option<f64>,
    /// Audio response format, for example `mp3` or `wav`.
    #[serde(default)]
    pub response_format: Option<String>,
    /// Whether an ambience/effect should loop when the vendor supports it.
    #[serde(default, alias = "loop")]
    pub loop_enabled: Option<bool>,
    /// Prompt adherence scale for the sound effect.
    #[serde(default)]
    pub prompt_influence: Option<f64>,
}

/// Input for `generation.video.avatar`.
///
/// Digital-human (lip-sync) video: a character reference image plus either
/// driving audio (`audioUrl`) or driving text (`prompt`, synthesized by the
/// vendor's TTS voice). Kling is the supported vendor.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateAvatarVideoInput {
    /// Optional idempotency key for replay-safe avatar requests.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Driving text synthesized by the vendor when `audioUrl` is absent.
    #[serde(default)]
    pub prompt: String,
    /// Vendor slug (`kling`).
    #[serde(default)]
    pub vendor: Option<String>,
    /// Provider model id or catalog key.
    #[serde(default)]
    pub model: Option<String>,
    /// Character portrait image URL the face is driven from.
    #[serde(default)]
    pub reference_images: Vec<String>,
    /// Asset ids of saved assets to use as the character portrait.
    #[serde(default)]
    pub reference_asset_ids: Vec<String>,
    /// Driving audio URL (mutually exclusive with TTS text in practice).
    #[serde(default)]
    pub audio_url: Option<String>,
    /// Language tag for the driving audio or TTS text.
    #[serde(default)]
    pub language: Option<String>,
}

/// Input for `generation.video.motion`.
///
/// Motion mimicry: a character reference image plus a motion reference video.
/// Kling and Vidu are the supported vendors.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateMotionMimicryInput {
    /// Optional idempotency key for replay-safe motion requests.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Text prompt guiding the transfer.
    #[serde(default)]
    pub prompt: String,
    /// Vendor slug (`kling`, `vidu`).
    #[serde(default)]
    pub vendor: Option<String>,
    /// Provider model id or catalog key.
    #[serde(default)]
    pub model: Option<String>,
    /// Character image URL.
    #[serde(default)]
    pub reference_images: Vec<String>,
    /// Asset ids of saved assets to use as the character image.
    #[serde(default)]
    pub reference_asset_ids: Vec<String>,
    /// Motion reference video URLs the character movement is copied from.
    #[serde(default)]
    pub reference_videos: Vec<String>,
    /// Optional role-tagged references using `first_frame`, `last_frame`,
    /// `audio`, or `video`.
    #[serde(default)]
    pub reference_assets: Vec<TaggedReferenceAsset>,
}

/// Input for `generation.audio.transcribe` (speech-to-text).
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscribeAudioInput {
    /// Optional idempotency key for replay-safe transcription requests.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Audio URL to transcribe.
    pub audio_url: String,
    /// Provider transcription model id.
    #[serde(default)]
    pub model: Option<String>,
    /// Source language hint (ISO-639-1), when known.
    #[serde(default)]
    pub language: Option<String>,
    /// Requested transcript response format when the vendor supports one.
    #[serde(default)]
    pub response_format: Option<String>,
    /// Optional context prompt passed to the provider.
    #[serde(default)]
    pub prompt: Option<String>,
}

/// Input for `generation.audio.translate` (speech-to-English text).
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateAudioInput {
    /// Optional idempotency key for replay-safe translation requests.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Audio URL to translate.
    pub audio_url: String,
    /// Provider translation model id.
    #[serde(default)]
    pub model: Option<String>,
    /// Optional target-language hint; the OpenAI-compatible surface translates
    /// to English and rejects an explicit target language.
    #[serde(default)]
    pub language: Option<String>,
    /// Requested translation response format when the vendor supports one.
    #[serde(default)]
    pub response_format: Option<String>,
    /// Optional context prompt passed to the provider.
    #[serde(default)]
    pub prompt: Option<String>,
}

/// Input for retrieval tools.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationRetrieveInput {
    /// Generation id returned by the create tool.
    pub generation_id: String,
    /// When true (the default), poll until the generation settles or the wait
    /// budget expires instead of returning the current snapshot immediately.
    #[serde(default)]
    pub wait: Option<bool>,
    /// Wait budget in seconds, clamped to `[1, 120]` (default 90). Ignored
    /// when `wait` is false.
    #[serde(default)]
    pub wait_timeout_seconds: Option<f64>,
}

/// Typed tool output shared by all generation tools.
///
/// Generation records and results are embedded as JSON values so the MCP
/// schema stays stable while the domain models evolve.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GenerationsToolOutput {
    /// Persisted generation record (status, ids, provider task id).
    pub generation: serde_json::Value,
    /// Persisted results for the generation.
    pub results: Vec<serde_json::Value>,
    /// Convenience list of media URLs extracted from the results.
    pub media_urls: Vec<String>,
}

/// Error payload returned by failed tool calls.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct GenerationsMcpToolError {
    /// Platform error code.
    pub code: i32,
    /// Human-readable error message.
    pub message: String,
}
