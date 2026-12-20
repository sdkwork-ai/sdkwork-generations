//! Model Context Protocol adapter for sdkwork-generations.
//!
//! Exposes the four agent-facing generation capabilities — image generation,
//! video generation, speech synthesis, and music generation — as MCP tools
//! backed by the generations service (vendor dispatch happens through the
//! provider adapters and the cloudrouter Rust SDK).

use std::sync::Arc;

use sdkwork_intelligence_generations_service::domain::models::{
    CreateGenerationCommandRequest, GenerationModality, GenerationRecord, GenerationResult,
};
use sdkwork_intelligence_generations_service::error::GenerationsError;

pub mod dto;
pub mod handler;
pub mod kernel_invoke;
pub mod kernel_mcp;
pub mod port;
pub mod transport;
pub mod wait;

pub use dto::*;
pub use handler::GenerationsMcpService;
pub use kernel_mcp::{
    generations_kernel_mcp_provider, GenerationsMcpProvider, GENERATIONS_MCP_PROVIDER_ID,
    GENERATIONS_MCP_SERVER_ID,
};
pub use port::{GenerationsMcpPort, InMemoryGenerationsMcpPort, StateGenerationsMcpPort};
pub use transport::{serve_stdio, streamable_http_service};

use sdkwork_intelligence_generations_service::GenerationsServiceState;

/// Shared alias so handlers stay decoupled from concrete service wiring.
pub type SharedGenerationsMcpPort = Arc<dyn GenerationsMcpPort>;

/// Build an MCP service bound to a generations service state.
pub fn generations_mcp_service(state: GenerationsServiceState) -> GenerationsMcpService {
    GenerationsMcpService::new(Arc::new(StateGenerationsMcpPort::new(state)))
}

/// Build an MCP service bound to a caller-supplied port.
pub fn generations_mcp_service_from_port(
    port: std::sync::Arc<dyn GenerationsMcpPort>,
) -> GenerationsMcpService {
    GenerationsMcpService::new(port)
}

/// Create a generation command from MCP tool inputs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn create_command(
    tenant_id: &str,
    prompt: &str,
    model: Option<&str>,
    parameters: serde_json::Value,
    input_asset_ids: Option<Vec<String>>,
) -> CreateGenerationCommandRequest {
    CreateGenerationCommandRequest {
        tenant_id: tenant_id.to_string(),
        organization_id: None,
        prompt: prompt.to_string(),
        model: model.map(str::to_string),
        input_asset_ids,
        parameters: Some(parameters),
        conversation_id: None,
    }
}

/// Map the image tool input to its operation and command parameters. Both the
/// RMCP handler and the kernel invoke path use this single mapping so image
/// edit controls cannot drift between surfaces.
pub(crate) fn image_parameters(
    input: &GenerateImageInput,
) -> Result<(String, serde_json::Value), GenerationsError> {
    let has_references =
        !input.reference_images.is_empty() || !input.reference_asset_ids.is_empty();
    if !has_references && (input.mask.is_some() || input.input_fidelity.is_some()) {
        return Err(GenerationsError::InvalidInput(
            "mask and inputFidelity require at least one reference image for image edit".to_string(),
        ));
    }
    if has_references && (input.style.is_some() || input.watermark.is_some()) {
        return Err(GenerationsError::InvalidInput(
            "style and watermark are supported for text-to-image only".to_string(),
        ));
    }
    let mut parameters = serde_json::Map::new();
    if let Some(vendor) = input.vendor.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        parameters.insert("vendor".to_string(), serde_json::json!(vendor));
    }
    if input.aspect_ratio.is_some()
        || input.resolution.is_some()
        || input.image_count.is_some()
        || input.quality.is_some()
    {
        parameters.insert(
            "generationConfig".to_string(),
            serde_json::json!({
                "aspectRatio": input.aspect_ratio,
                "resolution": input.resolution,
                "imageCount": input.image_count.unwrap_or(1),
                "quality": input.quality,
            }),
        );
    }
    if input.size.is_some() {
        parameters.insert("size".to_string(), serde_json::json!(input.size));
    }
    if let Some(seed) = input.seed {
        parameters.insert("seed".to_string(), serde_json::json!(seed));
    }
    if !has_references {
        if let Some(style) = input
            .style
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            parameters.insert("style".to_string(), serde_json::json!(style));
        }
        if let Some(watermark) = input.watermark {
            parameters.insert("watermark".to_string(), serde_json::json!(watermark));
        }
    }
    for (field, value) in [
        ("negativePrompt", input.negative_prompt.as_deref()),
        ("background", input.background.as_deref()),
        ("moderation", input.moderation.as_deref()),
        ("outputFormat", input.output_format.as_deref()),
        ("responseFormat", input.response_format.as_deref()),
        ("mask", input.mask.as_deref()),
        ("inputFidelity", input.input_fidelity.as_deref()),
    ] {
        if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
            parameters.insert(field.to_string(), serde_json::json!(value));
        }
    }
    if let Some(references) =
        reference_image_entries(&input.reference_images, &input.reference_asset_ids)
    {
        parameters.insert("referenceImages".to_string(), serde_json::json!(references));
    }
    let operation_type = if has_references {
        "image_edit"
    } else {
        "text_to_image"
    };
    Ok((operation_type.to_string(), serde_json::Value::Object(parameters)))
}

/// Map the video tool input to its operation and command parameters. Shared
/// by both MCP front ends so seed, negative prompt, mode and cfg options do
/// not diverge.
pub(crate) fn video_parameters(
    input: &GenerateVideoInput,
) -> Result<(String, serde_json::Value), GenerationsError> {
    let tagged = tagged_reference_entries(&input.reference_assets)?;
    let tagged_first_frame = input.reference_assets.iter().any(|asset| {
        matches!(
            normalized_reference_role(&asset.role).as_str(),
            "first_frame" | "start_frame"
        )
    });
    let tagged_last_frame = input.reference_assets.iter().any(|asset| {
        normalized_reference_role(&asset.role) == "last_frame"
    });
    let has_first_frame = !input.reference_images.is_empty()
        || !input.reference_asset_ids.is_empty()
        || tagged_first_frame;
    let has_last_frame = input
        .last_frame
        .as_deref()
        .map(str::trim)
        .is_some_and(|value| !value.is_empty())
        || tagged_last_frame;
    if has_last_frame && !has_first_frame {
        return Err(GenerationsError::InvalidInput(
            "lastFrame requires at least one first-frame reference image".to_string(),
        ));
    }
    let mut parameters = serde_json::Map::new();
    if let Some(vendor) = input.vendor.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        parameters.insert("vendor".to_string(), serde_json::json!(vendor));
    }
    if input.duration_seconds.is_some()
        || input.aspect_ratio.is_some()
        || input.resolution.is_some()
    {
        parameters.insert(
            "generationConfig".to_string(),
            serde_json::json!({
                "durationSeconds": input.duration_seconds,
                "aspectRatio": input.aspect_ratio,
                "resolution": input.resolution,
            }),
        );
    }
    for (field, value) in [
        ("negativePrompt", input.negative_prompt.as_deref()),
        ("mode", input.mode.as_deref()),
        ("generationMode", input.generation_mode.as_deref()),
    ] {
        if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
            parameters.insert(field.to_string(), serde_json::json!(value));
        }
    }
    if let Some(seed) = input.seed {
        parameters.insert("seed".to_string(), serde_json::json!(seed));
    }
    if let Some(cfg_scale) = input.cfg_scale {
        parameters.insert("cfgScale".to_string(), serde_json::json!(cfg_scale));
    }
    if let Some(audio) = input.audio {
        parameters.insert("audio".to_string(), serde_json::json!(audio));
    }
    if let Some(watermark) = input.watermark {
        parameters.insert("watermark".to_string(), serde_json::json!(watermark));
    }
    if let Some(references) =
        reference_image_entries(&input.reference_images, &input.reference_asset_ids)
    {
        parameters.insert("referenceImages".to_string(), serde_json::json!(references));
    }
    if let Some(last_frame) = input.last_frame.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        parameters.insert("imageTail".to_string(), serde_json::json!(last_frame));
    }
    if let Some(tagged) = tagged {
        parameters.insert("referenceAssets".to_string(), tagged);
    }
    let operation_type = if has_first_frame {
        "image_to_video"
    } else {
        "text_to_video"
    };
    Ok((operation_type.to_string(), serde_json::Value::Object(parameters)))
}

/// Map the music tool input to its operation and command parameters.
pub(crate) fn music_parameters(
    input: &GenerateMusicInput,
) -> (String, serde_json::Value) {
    let lyrics = input
        .lyrics
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let mut parameters = serde_json::Map::new();
    if let Some(vendor) = input.vendor.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        parameters.insert("vendor".to_string(), serde_json::json!(vendor));
    }
    for (field, value) in [
        ("tags", input.tags.as_deref()),
        ("title", input.title.as_deref()),
        ("negativeTags", input.negative_tags.as_deref()),
    ] {
        if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
            parameters.insert(field.to_string(), serde_json::json!(value));
        }
    }
    if let Some(lyrics) = lyrics {
        parameters.insert("lyrics".to_string(), serde_json::json!(lyrics));
    }
    if let Some(audio_url) = input
        .audio_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        parameters.insert("audioUrl".to_string(), serde_json::json!(audio_url));
    }
    if let Some(duration) = input.duration_seconds {
        parameters.insert(
            "generationConfig".to_string(),
            serde_json::json!({ "durationSeconds": duration }),
        );
    }
    if let Some(is_instrumental) = input.is_instrumental {
        parameters.insert("isInstrumental".to_string(), serde_json::json!(is_instrumental));
    }
    if let Some(lyrics_optimizer) = input.lyrics_optimizer {
        parameters.insert("lyricsOptimizer".to_string(), serde_json::json!(lyrics_optimizer));
    }
    if let Some(sample_rate) = input.sample_rate {
        parameters.insert("sampleRate".to_string(), serde_json::json!(sample_rate));
    }
    if let Some(audio_bitrate) = input.audio_bitrate {
        parameters.insert("audioBitrate".to_string(), serde_json::json!(audio_bitrate));
    }
    if let Some(audio_format) = input
        .audio_format
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        parameters.insert("audioFormat".to_string(), serde_json::json!(audio_format));
    }
    let operation_type = if lyrics.is_some() {
        "lyrics_to_music"
    } else {
        "text_to_music"
    };
    (operation_type.to_string(), serde_json::Value::Object(parameters))
}

/// Map the sound-effect tool input to the command parameter snapshot the
/// provider adapters read (`generationConfig.loop` and friends).
pub(crate) fn sound_effect_parameters(
    input: &GenerateSoundEffectInput,
) -> serde_json::Value {
    let mut parameters = serde_json::Map::new();
    if let Some(vendor) = input.vendor.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        parameters.insert("vendor".to_string(), serde_json::json!(vendor));
    }
    if let Some(format) = input.response_format.as_deref() {
        parameters.insert("responseFormat".to_string(), serde_json::json!(format));
    }
    let mut generation_config = serde_json::Map::new();
    if let Some(duration) = input.duration_seconds {
        generation_config.insert("durationSeconds".to_string(), serde_json::json!(duration));
    }
    if let Some(loop_enabled) = input.loop_enabled {
        generation_config.insert("loop".to_string(), serde_json::json!(loop_enabled));
    }
    if let Some(prompt_influence) = input.prompt_influence {
        generation_config.insert("promptInfluence".to_string(), serde_json::json!(prompt_influence));
    }
    if !generation_config.is_empty() {
        parameters.insert("generationConfig".to_string(), serde_json::Value::Object(generation_config));
    }
    serde_json::Value::Object(parameters)
}

/// Map the video-extension tool input to command parameters, preserving the
/// ordered source-video URLs the adapters consume.
pub(crate) fn video_extend_parameters(
    input: &GenerateVideoExtendInput,
) -> Result<serde_json::Value, GenerationsError> {
    let mut parameters = serde_json::Map::new();
    if let Some(vendor) = input.vendor.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        parameters.insert("vendor".to_string(), serde_json::json!(vendor));
    }
    let mut generation_config = serde_json::Map::new();
    if let Some(duration) = input.duration_seconds {
        generation_config.insert("durationSeconds".to_string(), serde_json::json!(duration));
    }
    if let Some(aspect_ratio) = input.aspect_ratio.as_deref() {
        generation_config.insert("aspectRatio".to_string(), serde_json::json!(aspect_ratio));
    }
    if let Some(resolution) = input.resolution.as_deref() {
        generation_config.insert("resolution".to_string(), serde_json::json!(resolution));
    }
    if !generation_config.is_empty() {
        parameters.insert("generationConfig".to_string(), serde_json::Value::Object(generation_config));
    }
    if let Some(seed) = input.seed {
        parameters.insert("seed".to_string(), serde_json::json!(seed));
    }
    if let Some(negative_prompt) = input.negative_prompt.as_deref() {
        parameters.insert("negativePrompt".to_string(), serde_json::json!(negative_prompt));
    }
    if let Some(mode) = input.mode.as_deref() {
        parameters.insert("mode".to_string(), serde_json::json!(mode));
    }
    if let Some(generation_mode) = input.generation_mode.as_deref() {
        parameters.insert("generationMode".to_string(), serde_json::json!(generation_mode));
    }
    if let Some(cfg_scale) = input.cfg_scale {
        parameters.insert("cfgScale".to_string(), serde_json::json!(cfg_scale));
    }
    if let Some(audio) = input.audio {
        parameters.insert("audio".to_string(), serde_json::json!(audio));
    }
    if let Some(watermark) = input.watermark {
        parameters.insert("watermark".to_string(), serde_json::json!(watermark));
    }
    if let Some(images) = reference_image_entries(&input.reference_images, &[]) {
        parameters.insert("referenceImages".to_string(), serde_json::json!(images));
    }
    if let Some(tagged) = tagged_reference_entries(&input.reference_assets)? {
        parameters.insert("referenceAssets".to_string(), tagged);
    }
    let videos = input
        .reference_videos
        .iter()
        .map(|url| url.trim())
        .filter(|url| !url.is_empty())
        .map(|url| serde_json::json!({ "url": url }))
        .collect::<Vec<_>>();
    if !videos.is_empty() {
        parameters.insert("referenceVideos".to_string(), serde_json::json!(videos));
    }
    Ok(serde_json::Value::Object(parameters))
}

/// Serialize a generation record and its results for MCP tool output.
pub(crate) fn generation_payload(
    record: &GenerationRecord,
    results: &[GenerationResult],
) -> crate::dto::GenerationsToolOutput {
    let record_value = serde_json::to_value(record).unwrap_or(serde_json::Value::Null);
    let result_values = results
        .iter()
        .map(|result| serde_json::to_value(result).unwrap_or(serde_json::Value::Null))
        .collect::<Vec<_>>();
    let media_urls = results
        .iter()
        .filter_map(|result| {
            result
                .resource_snapshot
                .as_ref()
                .and_then(|resource| resource.url.clone().or_else(|| resource.public_url.clone()))
        })
        .collect();
    crate::dto::GenerationsToolOutput {
        generation: record_value,
        results: result_values,
        media_urls,
    }
}

/// Parameters for `avatar_video` (digital-human lip-sync).
///
/// The vendor adapter reads the character portrait from `referenceImages` and
/// the driving audio from `audioUrl`; when neither audio nor text is supplied
/// the adapter rejects the command, so this builder forwards exactly what the
/// caller provided.
pub fn avatar_video_parameters(
    input: &GenerateAvatarVideoInput,
) -> Result<serde_json::Value, GenerationsError> {
    let audio_url = input
        .audio_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let has_prompt = !input.prompt.trim().is_empty();
    if has_prompt == audio_url.is_some() {
        return Err(GenerationsError::InvalidInput(
            "avatar accepts exactly one driver: prompt or audioUrl".to_string(),
        ));
    }
    let mut parameters = serde_json::Map::new();
    if let Some(references) =
        reference_image_entries(&input.reference_images, &input.reference_asset_ids)
    {
        parameters.insert("referenceImages".to_string(), serde_json::json!(references));
    }
    if let Some(audio_url) = audio_url {
        parameters.insert("audioUrl".to_string(), serde_json::json!(audio_url));
    }
    if let Some(language) = input
        .language
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        parameters.insert("language".to_string(), serde_json::json!(language));
    }
    Ok(serde_json::Value::Object(parameters))
}

/// Parameters for `motion_mimicry`.
///
/// The vendor adapter reads the character image from `referenceImages` and the
/// motion reference from `referenceVideos`.
pub fn motion_mimicry_parameters(
    reference_images: &[String],
    reference_asset_ids: &[String],
    reference_videos: &[String],
    reference_assets: &[TaggedReferenceAsset],
) -> Result<serde_json::Value, GenerationsError> {
    let mut parameters = serde_json::Map::new();
    if let Some(references) = reference_image_entries(reference_images, reference_asset_ids) {
        parameters.insert("referenceImages".to_string(), serde_json::json!(references));
    }
    let videos = reference_videos
        .iter()
        .map(|url| url.trim())
        .filter(|url| !url.is_empty())
        .map(|url| serde_json::json!({ "url": url }))
        .collect::<Vec<_>>();
    if !videos.is_empty() {
        parameters.insert("referenceVideos".to_string(), serde_json::json!(videos));
    }
    if let Some(tagged) = tagged_reference_entries(reference_assets)? {
        parameters.insert("referenceAssets".to_string(), tagged);
    }
    Ok(serde_json::Value::Object(parameters))
}

/// Parameters shared by the voice analysis tools (`transcription`,
/// `translation`): the audio URL plus an optional language hint.
pub fn voice_analysis_parameters(
    audio_url: &str,
    language: Option<&str>,
    response_format: Option<&str>,
) -> serde_json::Value {
    let mut parameters = serde_json::Map::new();
    parameters.insert("audioUrl".to_string(), serde_json::json!(audio_url.trim()));
    if let Some(language) = language.map(str::trim).filter(|value| !value.is_empty()) {
        parameters.insert("language".to_string(), serde_json::json!(language));
    }
    if let Some(format) = response_format.map(str::trim).filter(|value| !value.is_empty()) {
        parameters.insert("responseFormat".to_string(), serde_json::json!(format));
    }
    serde_json::Value::Object(parameters)
}

/// Parameters shared by speech synthesis on both MCP front ends.
pub fn speech_parameters(input: &SynthesizeSpeechInput) -> serde_json::Value {
    let mut parameters = serde_json::Map::new();
    if let Some(vendor) = input
        .vendor
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        parameters.insert("vendor".to_string(), serde_json::json!(vendor));
    }
    for (field, value) in [
        ("voice", input.voice.as_deref()),
        ("voiceId", input.voice_id.as_deref()),
        ("language", input.language.as_deref()),
        ("responseFormat", input.response_format.as_deref()),
    ] {
        if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
            parameters.insert(field.to_string(), serde_json::json!(value));
        }
    }
    if let Some(speed) = input.speed {
        parameters.insert("speed".to_string(), serde_json::json!(speed));
    }
    if let Some(seed) = input.seed {
        parameters.insert("seed".to_string(), serde_json::json!(seed));
    }
    for (field, value) in [
        ("stability", input.stability),
        ("similarity", input.similarity),
        ("style", input.style),
    ] {
        if let Some(value) = value {
            parameters.insert(field.to_string(), serde_json::json!(value));
        }
    }
    serde_json::Value::Object(parameters)
}

/// Adds the vendor override to a JSON parameter object when the caller named
/// one; absent keeps the modality/operation default vendor.
pub fn insert_vendor(parameters: &mut serde_json::Value, vendor: Option<&str>) {
    let Some(vendor) = vendor.map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };
    if let Some(map) = parameters.as_object_mut() {
        map.insert("vendor".to_string(), serde_json::json!(vendor));
    }
}

/// Builds the `parameters.referenceImages` entries consumed by the vendor
/// adapters: URLs become `{url}` entries and asset ids become `{assetId}`
/// entries. Asset ids are NOT resolved server-side yet — the creation
/// validation rejects assetId-only entries with guidance to pass URLs — so
/// callers should prefer URLs. An empty input yields `None` so callers only
/// insert the parameter when references exist.
pub(crate) fn reference_image_entries(
    reference_images: &[String],
    reference_asset_ids: &[String],
) -> Option<Vec<serde_json::Value>> {
    if reference_images.is_empty() && reference_asset_ids.is_empty() {
        return None;
    }
    let mut entries = reference_images
        .iter()
        .map(|url| serde_json::json!({ "url": url }))
        .collect::<Vec<_>>();
    entries.extend(
        reference_asset_ids
            .iter()
            .map(|asset_id| serde_json::json!({ "assetId": asset_id })),
    );
    Some(entries)
}

fn normalized_reference_role(role: &str) -> String {
    role.trim()
        .to_ascii_lowercase()
        .replace(['-', ' '], "_")
}

/// Map MCP role-tagged references to the same `referenceAssets` wire shape
/// the CLI skill sends. Unknown roles and empty URLs fail before dispatch.
pub(crate) fn tagged_reference_entries(
    assets: &[TaggedReferenceAsset],
) -> Result<Option<serde_json::Value>, GenerationsError> {
    let mut entries = Vec::with_capacity(assets.len());
    for asset in assets {
        let role = normalized_reference_role(&asset.role);
        if !["first_frame", "start_frame", "last_frame", "audio", "video"]
            .contains(&role.as_str())
        {
            return Err(GenerationsError::InvalidInput(format!(
                "referenceAssets role must be first_frame, last_frame, audio, or video; got {:?}",
                asset.role
            )));
        }
        let url = asset.url.trim();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(GenerationsError::InvalidInput(
                "referenceAssets entries must carry a public HTTP(S) URL".to_string(),
            ));
        }
        entries.push(serde_json::json!({ "role": role, "url": url }));
    }
    if entries.is_empty() {
        return Ok(None);
    }
    Ok(Some(serde_json::Value::Array(entries)))
}

/// Map a generations error into the MCP tool error payload.
pub(crate) fn tool_error(error: &GenerationsError) -> crate::dto::GenerationsMcpToolError {
    crate::dto::GenerationsMcpToolError {
        code: error.platform_code(),
        message: error.to_string(),
    }
}

/// Convenience helper resolving a modality slug into the domain enum.
pub(crate) fn modality_or_image(value: &str) -> GenerationModality {
    GenerationModality::parse(value).unwrap_or(GenerationModality::Image)
}

#[cfg(test)]
mod tests {
    use crate::port::InMemoryGenerationsMcpPort;
    use crate::GenerationsMcpService;

    #[tokio::test]
    async fn exposes_every_generation_modality_tool() {
        let service =
            GenerationsMcpService::new(std::sync::Arc::new(InMemoryGenerationsMcpPort::new()));
        let names = service
            .tools()
            .iter()
            .map(|tool| tool.name.to_string())
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 14);
        for expected in [
            "generation.image.create",
            "generation.image.retrieve",
            "generation.video.create",
            "generation.video.extend",
            "generation.video.retrieve",
            "generation.video.avatar",
            "generation.video.motion",
            "generation.speech.create",
            "generation.speech.options",
            "generation.audio.transcribe",
            "generation.audio.translate",
            "generation.music.create",
            "generation.music.retrieve",
            "generation.sound-effect.generate",
        ] {
            assert!(names.contains(&expected.to_string()), "missing {expected}");
        }
    }
}

#[cfg(test)]
mod reference_entries_tests {
    #[test]
    fn reference_entries_map_urls_and_asset_ids() {
        let entries = crate::reference_image_entries(
            &["https://cdn.example/a.png".to_string()],
            &["asset.1".to_string()],
        )
        .expect("entries exist");
        assert_eq!(
            entries,
            vec![
                serde_json::json!({ "url": "https://cdn.example/a.png" }),
                serde_json::json!({ "assetId": "asset.1" }),
            ]
        );
    }

    #[test]
    fn reference_entries_are_none_without_references() {
        assert!(crate::reference_image_entries(&[], &[]).is_none());
    }
}

#[cfg(test)]
mod image_parameter_tests {
    use crate::{image_parameters, GenerateImageInput};

    #[test]
    fn image_edit_parameters_carry_references_mask_and_output_controls() {
        let input: GenerateImageInput = serde_json::from_value(serde_json::json!({
            "prompt": "Replace the rainy window with a sunny street",
            "vendor": "openai",
            "referenceImages": ["https://cdn.example/room.png", "https://cdn.example/street.png"],
            "mask": "https://cdn.example/mask.png",
            "size": "1536x1024",
            "aspectRatio": "3:2",
            "resolution": "2K",
            "imageCount": 2,
            "quality": "high",
            "seed": 42,
            "negativePrompt": "text, watermark",
            "background": "opaque",
            "moderation": "low",
            "inputFidelity": "high",
            "outputFormat": "webp",
            "responseFormat": "url"
        }))
        .expect("image input parses");
        let (operation, parameters) = image_parameters(&input).expect("image parameters map");
        assert_eq!(operation, "image_edit");
        assert_eq!(parameters["vendor"], "openai");
        assert_eq!(parameters["generationConfig"]["aspectRatio"], "3:2");
        assert_eq!(parameters["generationConfig"]["resolution"], "2K");
        assert_eq!(parameters["generationConfig"]["imageCount"], 2);
        assert_eq!(parameters["generationConfig"]["quality"], "high");
        assert_eq!(parameters["size"], "1536x1024");
        assert_eq!(parameters["seed"], 42);
        assert_eq!(parameters["negativePrompt"], "text, watermark");
        assert_eq!(parameters["background"], "opaque");
        assert_eq!(parameters["moderation"], "low");
        assert_eq!(parameters["inputFidelity"], "high");
        assert_eq!(parameters["outputFormat"], "webp");
        assert_eq!(parameters["responseFormat"], "url");
        assert_eq!(parameters["mask"], "https://cdn.example/mask.png");
        assert_eq!(
            parameters["referenceImages"],
            serde_json::json!([
                { "url": "https://cdn.example/room.png" },
                { "url": "https://cdn.example/street.png" }
            ])
        );
    }

    #[test]
    fn mask_or_fidelity_without_references_is_rejected_before_dispatch() {
        for field in ["mask", "inputFidelity"] {
            let mut value = serde_json::json!({ "prompt": "A studio poster" });
            value[field] = serde_json::json!("https://cdn.example/value");
            let input: GenerateImageInput =
                serde_json::from_value(value).expect("image input parses");
            assert!(image_parameters(&input).is_err(), "{field} needs a reference image");
        }
    }

    #[test]
    fn image_generate_maps_style_and_watermark_and_edit_rejects_them() {
        let generate: crate::GenerateImageInput = serde_json::from_value(serde_json::json!({
            "prompt": "A studio poster",
            "style": "vivid",
            "watermark": true
        }))
        .expect("image input parses");
        let (operation, parameters) = crate::image_parameters(&generate).expect("image maps");
        assert_eq!(operation, "text_to_image");
        assert_eq!(parameters["style"], "vivid");
        assert_eq!(parameters["watermark"], true);

        let edit: crate::GenerateImageInput = serde_json::from_value(serde_json::json!({
            "prompt": "Replace the background",
            "referenceImages": ["https://cdn.example/ref.png"],
            "style": "vivid"
        }))
        .expect("image input parses");
        assert!(crate::image_parameters(&edit).is_err());
    }
}

#[cfg(test)]
mod video_music_parameter_tests {
    use crate::{
        avatar_video_parameters, music_parameters, video_parameters, GenerateAvatarVideoInput,
        GenerateMusicInput, GenerateVideoInput,
    };

    #[test]
    fn video_parameters_keep_every_tool_field_on_both_dispatch_paths() {
        let input: GenerateVideoInput = serde_json::from_value(serde_json::json!({
            "prompt": "A drone follows the coastline",
            "vendor": "kling",
            "durationSeconds": 5,
            "aspectRatio": "16:9",
            "resolution": "1080p",
            "seed": 77,
            "negativePrompt": "text, watermark",
            "mode": "pro",
            "cfgScale": 0.7,
            "watermark": true,
            "generationMode": "start_end_frame",
            "audio": true,
            "referenceImages": ["https://cdn.example/first.png"],
            "lastFrame": "https://cdn.example/last.png"
        }))
        .expect("video input parses");
        let (operation, parameters) = video_parameters(&input).expect("video maps");
        assert_eq!(operation, "image_to_video");
        assert_eq!(parameters["vendor"], "kling");
        assert_eq!(parameters["generationConfig"]["durationSeconds"], 5);
        assert_eq!(parameters["generationConfig"]["aspectRatio"], "16:9");
        assert_eq!(parameters["generationConfig"]["resolution"], "1080p");
        assert_eq!(parameters["seed"], 77);
        assert_eq!(parameters["negativePrompt"], "text, watermark");
        assert_eq!(parameters["mode"], "pro");
        assert_eq!(parameters["cfgScale"], 0.7);
        assert_eq!(parameters["watermark"], true);
        assert_eq!(parameters["generationMode"], "start_end_frame");
        assert_eq!(parameters["audio"], true);
        assert_eq!(parameters["referenceImages"][0]["url"], "https://cdn.example/first.png");
        assert_eq!(parameters["imageTail"], "https://cdn.example/last.png");
    }

    #[test]
    fn video_parameters_reject_last_frame_without_a_first_frame() {
        let input: GenerateVideoInput = serde_json::from_value(serde_json::json!({
            "prompt": "A drone follows the coastline",
            "lastFrame": "https://cdn.example/last.png"
        }))
        .expect("video input parses");
        assert!(video_parameters(&input).is_err());
    }

    #[test]
    fn music_parameters_keep_vendor_instrumental_optimizer_and_lyrics() {
        let input: GenerateMusicInput = serde_json::from_value(serde_json::json!({
            "prompt": "A cinematic theme",
            "vendor": "minimax",
            "tags": "cinematic, strings",
            "title": "Northbound",
            "lyrics": "Line one\nLine two",
            "durationSeconds": 90,
            "negativeTags": "metal",
            "isInstrumental": true,
            "lyricsOptimizer": false,
            "sampleRate": 44100,
            "audioBitrate": 128,
            "audioFormat": "mp3"
            ,"audioUrl": "https://cdn.example/reference.wav"
        }))
        .expect("music input parses");
        let (operation, parameters) = music_parameters(&input);
        assert_eq!(operation, "lyrics_to_music");
        assert_eq!(parameters["vendor"], "minimax");
        assert_eq!(parameters["tags"], "cinematic, strings");
        assert_eq!(parameters["title"], "Northbound");
        assert_eq!(parameters["lyrics"], "Line one\nLine two");
        assert_eq!(parameters["generationConfig"]["durationSeconds"], 90.0);
        assert_eq!(parameters["negativeTags"], "metal");
        assert_eq!(parameters["isInstrumental"], true);
        assert_eq!(parameters["lyricsOptimizer"], false);
        assert_eq!(parameters["sampleRate"], 44100);
        assert_eq!(parameters["audioBitrate"], 128);
        assert_eq!(parameters["audioFormat"], "mp3");
        assert_eq!(parameters["audioUrl"], "https://cdn.example/reference.wav");
    }

    #[test]
    fn video_extend_parameters_keep_generation_mode_and_audio() {
        use crate::{video_extend_parameters, GenerateVideoExtendInput};
        let input: GenerateVideoExtendInput = serde_json::from_value(serde_json::json!({
            "prompt": "Keep the camera moving forward",
            "referenceVideos": ["https://cdn.example/source.mp4"],
            "durationSeconds": 5,
            "generationMode": "reference_to_video",
            "audio": false,
            "watermark": false,
            "referenceAssets": [
                { "role": "audio", "url": "https://cdn.example/voice.mp3" },
                { "role": "video", "url": "https://cdn.example/motion.mp4" }
            ]
        }))
        .expect("video extend input parses");
        let parameters = video_extend_parameters(&input).expect("video extend parameters map");
        assert_eq!(parameters["generationMode"], "reference_to_video");
        assert_eq!(parameters["audio"], false);
        assert_eq!(parameters["watermark"], false);
        assert_eq!(parameters["referenceVideos"][0]["url"], "https://cdn.example/source.mp4");
        assert_eq!(parameters["referenceAssets"][0]["role"], "audio");
        assert_eq!(parameters["referenceAssets"][1]["role"], "video");
    }

    #[test]
    fn tagged_first_frame_selects_image_to_video_without_reference_images() {
        let input: GenerateVideoInput = serde_json::from_value(serde_json::json!({
            "prompt": "The character turns toward the camera",
            "referenceAssets": [
                { "role": "first_frame", "url": "https://cdn.example/start.png" }
            ]
        }))
        .expect("video input parses");
        let (operation, parameters) = video_parameters(&input).expect("video maps");
        assert_eq!(operation, "image_to_video");
        assert_eq!(parameters["referenceAssets"][0]["role"], "first_frame");
    }

    #[test]
    fn tagged_last_frame_without_first_frame_is_rejected() {
        let input: GenerateVideoInput = serde_json::from_value(serde_json::json!({
            "prompt": "A slow reveal",
            "referenceAssets": [
                { "role": "last_frame", "url": "https://cdn.example/end.png" }
            ]
        }))
        .expect("video input parses");
        assert!(video_parameters(&input).is_err());
    }

    #[test]
    fn unknown_tagged_reference_role_is_rejected() {
        let input: GenerateVideoInput = serde_json::from_value(serde_json::json!({
            "prompt": "A slow reveal",
            "referenceAssets": [
                { "role": "mystery", "url": "https://cdn.example/unknown.png" }
            ]
        }))
        .expect("video input parses");
        assert!(video_parameters(&input).is_err());
    }

    #[test]
    fn tagged_reference_url_must_be_public_http() {
        let input: GenerateVideoInput = serde_json::from_value(serde_json::json!({
            "prompt": "A slow reveal",
            "referenceAssets": [
                { "role": "first_frame", "url": "not-a-url" }
            ]
        }))
        .expect("video input parses");
        assert!(video_parameters(&input).is_err());
    }

    #[test]
    fn avatar_accepts_exactly_one_driver() {
        let parse = |value| -> GenerateAvatarVideoInput {
            serde_json::from_value(value).expect("avatar input parses")
        };
        let portrait = serde_json::json!(["https://cdn.example/portrait.png"]);
        let both = parse(serde_json::json!({
            "prompt": "Hello",
            "audioUrl": "https://cdn.example/voice.mp3",
            "referenceImages": portrait.clone()
        }));
        assert!(avatar_video_parameters(&both).is_err());
        let text_only = parse(serde_json::json!({
            "prompt": "Hello",
            "referenceImages": portrait.clone()
        }));
        assert!(avatar_video_parameters(&text_only).is_ok());
        let audio_only = parse(serde_json::json!({
            "audioUrl": "https://cdn.example/voice.mp3",
            "referenceImages": portrait.clone()
        }));
        assert!(avatar_video_parameters(&audio_only).is_ok());
        let neither = parse(serde_json::json!({ "referenceImages": portrait }));
        assert!(avatar_video_parameters(&neither).is_err());
    }
}

#[cfg(test)]
mod audio_parameter_tests {
    use crate::{speech_parameters, voice_analysis_parameters, SynthesizeSpeechInput};

    #[test]
    fn speech_parameters_keep_voice_id_and_response_format() {
        let input: SynthesizeSpeechInput = serde_json::from_value(serde_json::json!({
        "text": "Welcome to SDKWork",
        "vendor": "minimax",
        "voice": "alloy",
            "voiceId": "voice-123",
            "responseFormat": "mp3",
            "speed": 1.1,
            "language": "en",
            "seed": 42,
            "stability": 0.4,
            "similarity": 0.8,
            "style": 0.25
        }))
        .expect("speech input parses");
        let parameters = speech_parameters(&input);
        assert_eq!(parameters["vendor"], "minimax");
        assert_eq!(parameters["voice"], "alloy");
        assert_eq!(parameters["voiceId"], "voice-123");
        assert_eq!(parameters["responseFormat"], "mp3");
        assert_eq!(parameters["speed"], 1.1);
        assert_eq!(parameters["language"], "en");
        assert_eq!(parameters["seed"], 42);
        assert_eq!(parameters["stability"], 0.4);
        assert_eq!(parameters["similarity"], 0.8);
        assert_eq!(parameters["style"], 0.25);
    }

    #[test]
    fn voice_analysis_parameters_keep_language_and_response_format() {
        let parameters =
            voice_analysis_parameters("https://cdn.example/audio.mp3", Some("en"), Some("json"));
        assert_eq!(parameters["audioUrl"], "https://cdn.example/audio.mp3");
        assert_eq!(parameters["language"], "en");
        assert_eq!(parameters["responseFormat"], "json");
    }
}

#[cfg(test)]
mod kernel_mcp_tests {
    use std::sync::Arc;

    use sdkwork_agent_kernel::{McpProvider, ToolCall};

    use crate::port::InMemoryGenerationsMcpPort;
    use crate::{GenerationsMcpProvider, GENERATIONS_MCP_PROVIDER_ID, GENERATIONS_MCP_SERVER_ID};

    #[test]
    fn provider_follows_rig_mcp_convention() {
        let provider = GenerationsMcpProvider::new(Arc::new(InMemoryGenerationsMcpPort::new()));

        let manifest = provider.provider_manifest();
        assert_eq!(manifest.provider_id, GENERATIONS_MCP_PROVIDER_ID);
        assert!(manifest.capabilities.contains(&"mcp.tools".to_string()));

        let servers = provider.list_servers().expect("servers list");
        assert_eq!(servers.len(), 1);
        let server = &servers[0];
        assert_eq!(server.server_id, GENERATIONS_MCP_SERVER_ID);
        assert!(server.permits_tool("mcp__generations__image.create"));
        assert!(!server.permits_tool("mcp__generations__unknown.tool"));
        assert!(!server.permits_tool("mcp__other__image.create"));
    }

    #[test]
    fn tool_descriptors_use_mcp_namespace_and_json_schema() {
        let provider = GenerationsMcpProvider::new(Arc::new(InMemoryGenerationsMcpPort::new()));
        let tools = provider
            .list_tools(GENERATIONS_MCP_SERVER_ID)
            .expect("tools list");

        assert_eq!(tools.len(), 14);
        for tool in &tools {
            assert!(
                tool.tool_id.starts_with("mcp__generations__"),
                "tool id {0} must follow mcp__<server>__<tool> naming",
                tool.tool_id
            );
            assert_eq!(tool.provider_id, GENERATIONS_MCP_PROVIDER_ID);
            let schema = tool.input_schema.as_ref().expect("input schema present");
            assert_eq!(
                schema.dialect.as_deref(),
                Some("https://json-schema.org/draft/2020-12/schema")
            );
            assert!(schema.document_json().is_some(), "schema document parses");
        }
        let image = tools
            .iter()
            .find(|tool| tool.tool_id == "mcp__generations__image.create")
            .expect("image.create tool");
        assert!(image
            .policy_categories
            .contains(&"media.generation.image".to_string()));

        // Every modality the generations app-api serves has a tool, and the new
        // media tools carry the same schema contract.
        for tool_id in [
            "mcp__generations__video.avatar",
            "mcp__generations__video.motion",
            "mcp__generations__video.extend",
            "mcp__generations__sound-effect.generate",
            "mcp__generations__audio.transcribe",
            "mcp__generations__audio.translate",
        ] {
            assert!(
                tools.iter().any(|tool| tool.tool_id == tool_id),
                "missing {tool_id}"
            );
        }
    }

    #[test]
    fn invoke_routes_to_generations_port() {
        let port: Arc<dyn crate::port::GenerationsMcpPort> =
            Arc::new(InMemoryGenerationsMcpPort::new());
        let provider = GenerationsMcpProvider::new(Arc::clone(&port));

        let result = provider
            .invoke_tool(
                GENERATIONS_MCP_SERVER_ID,
                ToolCall::new(
                    "call-1",
                    "mcp__generations__image.create",
                    r#"{"prompt": "a cat", "vendor": "openai"}"#,
                ),
            )
            .expect("invoke succeeds");
        assert_eq!(result.status, "succeeded");
        let output: serde_json::Value =
            serde_json::from_str(&result.output).expect("output parses");
        assert!(output["generation"]["id"].is_string());
        assert_eq!(output["generation"]["modality"], "image");
    }

    #[test]
    fn image_create_with_same_idempotency_key_replays_the_same_generation() {
        let port: Arc<dyn crate::port::GenerationsMcpPort> =
            Arc::new(InMemoryGenerationsMcpPort::new());
        let provider = GenerationsMcpProvider::new(Arc::clone(&port));
        let call = |id: &str| {
            provider
                .invoke_tool(
                    GENERATIONS_MCP_SERVER_ID,
                    ToolCall::new(
                        id,
                        "mcp__generations__image.create",
                        r#"{"prompt": "a red bicycle", "idempotencyKey": "replay-key-1"}"#,
                    ),
                )
                .expect("invoke succeeds")
        };
        let first = call("call-a");
        let replay = call("call-b");
        assert_eq!(first.status, "succeeded", "{:?}", first.error);
        assert_eq!(replay.status, "succeeded", "{:?}", replay.error);
        let first_output: serde_json::Value =
            serde_json::from_str(&first.output).expect("first output parses");
        let replay_output: serde_json::Value =
            serde_json::from_str(&replay.output).expect("replay output parses");
        assert_eq!(
            first_output["generation"]["id"],
            replay_output["generation"]["id"],
            "the same key must not dispatch a second billable generation"
        );
    }

    #[test]
    fn invoke_unknown_tool_fails_closed() {
        let provider = GenerationsMcpProvider::new(Arc::new(InMemoryGenerationsMcpPort::new()));
        let result = provider
            .invoke_tool(
                GENERATIONS_MCP_SERVER_ID,
                ToolCall::new("call-2", "mcp__generations__unknown.tool", "{}"),
            )
            .expect("invoke returns a failed result");
        assert_eq!(result.status, "failed");
        assert!(result.error.is_some());
    }

    #[test]
    fn invoke_routes_video_extend_and_sound_effects_to_their_operations() {
        let port: Arc<dyn crate::port::GenerationsMcpPort> =
            Arc::new(InMemoryGenerationsMcpPort::new());
        let provider = GenerationsMcpProvider::new(Arc::clone(&port));

        let extended = provider
            .invoke_tool(
                GENERATIONS_MCP_SERVER_ID,
                ToolCall::new(
                    "call-extend",
                    "mcp__generations__video.extend",
                    r#"{"prompt": "Continue the shot", "referenceVideos": ["https://cdn.example/source.mp4"], "durationSeconds": 4}"#,
                ),
            )
            .expect("invoke succeeds");
        assert_eq!(extended.status, "succeeded", "{:?}", extended.error);
        let output: serde_json::Value =
            serde_json::from_str(&extended.output).expect("output parses");
        assert_eq!(output["generation"]["modality"], "video");
        assert_eq!(output["generation"]["operationType"], "video_extend");

        let sound = provider
            .invoke_tool(
                GENERATIONS_MCP_SERVER_ID,
                ToolCall::new(
                    "call-sound",
                    "mcp__generations__sound-effect.generate",
                    r#"{"prompt": "Rain on a tin roof", "durationSeconds": 3, "loop": true, "promptInfluence": 0.4}"#,
                ),
            )
            .expect("invoke succeeds");
        assert_eq!(sound.status, "succeeded", "{:?}", sound.error);
        let output: serde_json::Value =
            serde_json::from_str(&sound.output).expect("output parses");
        assert_eq!(output["generation"]["modality"], "sfx");
        assert_eq!(output["generation"]["operationType"], "sound_effects");
    }
}
