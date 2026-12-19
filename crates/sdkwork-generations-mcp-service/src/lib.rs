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
) -> serde_json::Value {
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
    if let Some(cfg_scale) = input.cfg_scale {
        parameters.insert("cfgScale".to_string(), serde_json::json!(cfg_scale));
    }
    if let Some(images) = reference_image_entries(&input.reference_images, &[]) {
        parameters.insert("referenceImages".to_string(), serde_json::json!(images));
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
    serde_json::Value::Object(parameters)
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
    reference_images: &[String],
    reference_asset_ids: &[String],
    audio_url: Option<&str>,
    language: Option<&str>,
) -> serde_json::Value {
    let mut parameters = serde_json::Map::new();
    if let Some(references) = reference_image_entries(reference_images, reference_asset_ids) {
        parameters.insert("referenceImages".to_string(), serde_json::json!(references));
    }
    if let Some(audio_url) = audio_url.map(str::trim).filter(|value| !value.is_empty()) {
        parameters.insert("audioUrl".to_string(), serde_json::json!(audio_url));
    }
    if let Some(language) = language.map(str::trim).filter(|value| !value.is_empty()) {
        parameters.insert("language".to_string(), serde_json::json!(language));
    }
    serde_json::Value::Object(parameters)
}

/// Parameters for `motion_mimicry`.
///
/// The vendor adapter reads the character image from `referenceImages` and the
/// motion reference from `referenceVideos`.
pub fn motion_mimicry_parameters(
    reference_images: &[String],
    reference_asset_ids: &[String],
    reference_videos: &[String],
) -> serde_json::Value {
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
    serde_json::Value::Object(parameters)
}

/// Parameters shared by the voice analysis tools (`transcription`,
/// `translation`): the audio URL plus an optional language hint.
pub fn voice_analysis_parameters(audio_url: &str, language: Option<&str>) -> serde_json::Value {
    let mut parameters = serde_json::Map::new();
    parameters.insert("audioUrl".to_string(), serde_json::json!(audio_url.trim()));
    if let Some(language) = language.map(str::trim).filter(|value| !value.is_empty()) {
        parameters.insert("language".to_string(), serde_json::json!(language));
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
    use crate::{generations_mcp_service_from_port, GenerationsMcpService};

    #[tokio::test]
    async fn exposes_every_generation_modality_tool() {
        let service =
            GenerationsMcpService::new(std::sync::Arc::new(InMemoryGenerationsMcpPort::new()));
        let names = service
            .tools()
            .iter()
            .map(|tool| tool.name.to_string())
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 13);
        for expected in [
            "generation.image.create",
            "generation.image.retrieve",
            "generation.video.create",
            "generation.video.extend",
            "generation.video.retrieve",
            "generation.video.avatar",
            "generation.video.motion",
            "generation.speech.create",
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

        assert_eq!(tools.len(), 13);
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
