//! MCP server handler exposing generation tools.

use std::sync::Arc;

use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{
        ErrorData, Implementation, ListPromptsResult, ListResourcesResult, ServerCapabilities,
        ServerInfo,
    },
    tool, tool_handler, tool_router, Json, ServerHandler,
};
use serde_json::Value;

use crate::dto::{
    GenerateAvatarVideoInput, GenerateImageInput, GenerateMotionMimicryInput, GenerateMusicInput,
    GenerateSoundEffectInput, GenerateVideoExtendInput, GenerateVideoInput, GenerationRetrieveInput,
    GenerationsMcpToolError, SynthesizeSpeechInput, TranscribeAudioInput, TranslateAudioInput,
};
use crate::port::GenerationsMcpPort;
use crate::{generation_payload, modality_or_image, tool_error};

/// MCP service exposing generation capabilities to chat agents.
#[derive(Clone)]
pub struct GenerationsMcpService {
    port: Arc<dyn GenerationsMcpPort>,
    tool_router: ToolRouter<Self>,
}

impl GenerationsMcpService {
    /// Build the MCP service over a generations port.
    pub fn new(port: Arc<dyn GenerationsMcpPort>) -> Self {
        Self {
            port,
            tool_router: Self::tool_router(),
        }
    }

    /// List the tools this service exposes.
    pub fn tools(&self) -> Vec<rmcp::model::Tool> {
        self.tool_router.list_all()
    }
}

#[tool_router]
impl GenerationsMcpService {
    #[tool(
        name = "generation.image.create",
        description = "Generate images (text-to-image or image edit when reference images are provided)."
    )]
    async fn image_create(
        &self,
        Parameters(input): Parameters<GenerateImageInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        let mut parameters = serde_json::Map::new();
        if let Some(vendor) = input.vendor.as_deref() {
            parameters.insert("vendor".to_string(), Value::String(vendor.to_string()));
        }
        if let Some(aspect_ratio) = input.aspect_ratio.as_deref() {
            parameters.insert(
                "generationConfig".to_string(),
                serde_json::json!({
                    "aspectRatio": aspect_ratio,
                    "imageCount": input.image_count.unwrap_or(1),
                    "quality": input.quality,
                }),
            );
        } else if input.image_count.is_some() || input.quality.is_some() {
            parameters.insert(
                "generationConfig".to_string(),
                serde_json::json!({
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
        if let Some(references) =
            crate::reference_image_entries(&input.reference_images, &input.reference_asset_ids)
        {
            parameters.insert("referenceImages".to_string(), serde_json::json!(references));
        }
        let operation_type =
            if input.reference_images.is_empty() && input.reference_asset_ids.is_empty() {
                "text_to_image"
            } else {
                "image_edit"
            };
        let command = crate::create_command(
            &tenant_id(),
            &input.prompt,
            input.model.as_deref(),
            Value::Object(parameters),
            None,
        );
        let record = self
            .port
            .create_generation(modality_or_image("image"), operation_type, &command)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    #[tool(
        name = "generation.image.retrieve",
        description = "Retrieve an image generation (status plus result URLs) by generation id. Waits for completion by default (up to the waitTimeoutSeconds budget)."
    )]
    async fn image_retrieve(
        &self,
        Parameters(input): Parameters<GenerationRetrieveInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        self.retrieve(input).await
    }

    #[tool(
        name = "generation.video.create",
        description = "Generate videos (text-to-video, image-to-video, or start-end frame interpolation)."
    )]
    async fn video_create(
        &self,
        Parameters(input): Parameters<GenerateVideoInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        let mut parameters = serde_json::Map::new();
        if let Some(vendor) = input.vendor.as_deref() {
            parameters.insert("vendor".to_string(), Value::String(vendor.to_string()));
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
        if let Some(seed) = input.seed {
            parameters.insert("seed".to_string(), serde_json::json!(seed));
        }
        if let Some(negative_prompt) = input.negative_prompt.as_deref() {
            parameters.insert(
                "negativePrompt".to_string(),
                Value::String(negative_prompt.to_string()),
            );
        }
        if let Some(mode) = input.mode.as_deref() {
            parameters.insert("mode".to_string(), Value::String(mode.to_string()));
        }
        if let Some(cfg_scale) = input.cfg_scale {
            parameters.insert("cfgScale".to_string(), serde_json::json!(cfg_scale));
        }
        if let Some(references) =
            crate::reference_image_entries(&input.reference_images, &input.reference_asset_ids)
        {
            parameters.insert("referenceImages".to_string(), serde_json::json!(references));
        }
        if let Some(last_frame) = input.last_frame.as_deref() {
            parameters.insert(
                "imageTail".to_string(),
                Value::String(last_frame.to_string()),
            );
        }
        let operation_type =
            if input.reference_images.is_empty() && input.reference_asset_ids.is_empty() {
                "text_to_video"
            } else {
                "image_to_video"
            };
        let command = crate::create_command(
            &tenant_id(),
            &input.prompt,
            input.model.as_deref(),
            Value::Object(parameters),
            None,
        );
        let record = self
            .port
            .create_generation(modality_or_image("video"), operation_type, &command)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    #[tool(
        name = "generation.video.retrieve",
        description = "Retrieve a video generation (status plus result URLs) by generation id. Waits for completion by default (up to the waitTimeoutSeconds budget)."
    )]
    async fn video_retrieve(
        &self,
        Parameters(input): Parameters<GenerationRetrieveInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        self.retrieve(input).await
    }

    #[tool(
        name = "generation.video.extend",
        description = "Extend an existing video clip from supplied source video URLs."
    )]
    async fn video_extend(
        &self,
        Parameters(input): Parameters<GenerateVideoExtendInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        let parameters = crate::video_extend_parameters(&input);
        let command = crate::create_command(
            &tenant_id(),
            &input.prompt,
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation(modality_or_image("video"), "video_extend", &command)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    #[tool(
        name = "generation.video.avatar",
        description = "Generate a digital-human (lip-sync) video from a character image plus driving audio (audioUrl) or driving text (prompt)."
    )]
    async fn video_avatar(
        &self,
        Parameters(input): Parameters<GenerateAvatarVideoInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        let mut parameters = crate::avatar_video_parameters(
            &input.reference_images,
            &input.reference_asset_ids,
            input.audio_url.as_deref(),
            input.language.as_deref(),
        );
        crate::insert_vendor(&mut parameters, input.vendor.as_deref());
        let command = crate::create_command(
            &tenant_id(),
            &input.prompt,
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation(modality_or_image("video"), "avatar_video", &command)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    #[tool(
        name = "generation.video.motion",
        description = "Transfer the motion of a reference video onto a character image (motion mimicry)."
    )]
    async fn video_motion(
        &self,
        Parameters(input): Parameters<GenerateMotionMimicryInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        let mut parameters = crate::motion_mimicry_parameters(
            &input.reference_images,
            &input.reference_asset_ids,
            &input.reference_videos,
        );
        crate::insert_vendor(&mut parameters, input.vendor.as_deref());
        let command = crate::create_command(
            &tenant_id(),
            &input.prompt,
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation(modality_or_image("video"), "motion_mimicry", &command)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    #[tool(
        name = "generation.speech.create",
        description = "Synthesize speech audio from text (text-to-speech)."
    )]
    async fn speech_create(
        &self,
        Parameters(input): Parameters<SynthesizeSpeechInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        let mut parameters = serde_json::Map::new();
        if let Some(voice) = input.voice.as_deref() {
            parameters.insert("voice".to_string(), Value::String(voice.to_string()));
        }
        if let Some(format) = input.response_format.as_deref() {
            parameters.insert(
                "responseFormat".to_string(),
                Value::String(format.to_string()),
            );
        }
        if let Some(speed) = input.speed {
            parameters.insert("speed".to_string(), serde_json::json!(speed));
        }
        let command = crate::create_command(
            &tenant_id(),
            &input.text,
            input.model.as_deref(),
            Value::Object(parameters),
            None,
        );
        let record = self
            .port
            .create_generation(modality_or_image("voice"), "speech", &command)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    #[tool(
        name = "generation.audio.transcribe",
        description = "Transcribe an audio URL to text (speech-to-text)."
    )]
    async fn audio_transcribe(
        &self,
        Parameters(input): Parameters<TranscribeAudioInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        let parameters =
            crate::voice_analysis_parameters(&input.audio_url, input.language.as_deref());
        let command = crate::create_command(
            &tenant_id(),
            input.prompt.as_deref().unwrap_or_default(),
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation(modality_or_image("voice"), "transcription", &command)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    #[tool(
        name = "generation.audio.translate",
        description = "Translate an audio URL to English text."
    )]
    async fn audio_translate(
        &self,
        Parameters(input): Parameters<TranslateAudioInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        let parameters =
            crate::voice_analysis_parameters(&input.audio_url, input.language.as_deref());
        let command = crate::create_command(
            &tenant_id(),
            input.prompt.as_deref().unwrap_or_default(),
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation(modality_or_image("voice"), "translation", &command)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    #[tool(
        name = "generation.sound-effect.generate",
        description = "Generate one sound effect from a concrete description."
    )]
    async fn sound_effect_generate(
        &self,
        Parameters(input): Parameters<GenerateSoundEffectInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        let parameters = crate::sound_effect_parameters(&input);
        let command = crate::create_command(
            &tenant_id(),
            &input.prompt,
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation(modality_or_image("sfx"), "sound_effects", &command)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    #[tool(
        name = "generation.music.create",
        description = "Generate music tracks (text-to-music or lyrics-to-music)."
    )]
    async fn music_create(
        &self,
        Parameters(input): Parameters<GenerateMusicInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        let mut parameters = serde_json::Map::new();
        if let Some(is_instrumental) = input.is_instrumental {
            parameters.insert(
                "isInstrumental".to_string(),
                serde_json::json!(is_instrumental),
            );
        }
        if let Some(lyrics_optimizer) = input.lyrics_optimizer {
            parameters.insert(
                "lyricsOptimizer".to_string(),
                serde_json::json!(lyrics_optimizer),
            );
        }
        // Vendor forwarding mirrors image.create: without it the modality
        // default vendor (suno) applies and the LLM's vendor/model selection
        // is silently dropped.
        if let Some(vendor) = input.vendor.as_deref() {
            parameters.insert("vendor".to_string(), Value::String(vendor.to_string()));
        }
        if let Some(tags) = input.tags.as_deref() {
            parameters.insert("tags".to_string(), Value::String(tags.to_string()));
        }
        if let Some(title) = input.title.as_deref() {
            parameters.insert("title".to_string(), Value::String(title.to_string()));
        }
        if let Some(lyrics) = input.lyrics.as_deref() {
            parameters.insert("lyrics".to_string(), Value::String(lyrics.to_string()));
        }
        if let Some(duration) = input.duration_seconds {
            parameters.insert(
                "generationConfig".to_string(),
                serde_json::json!({ "durationSeconds": duration }),
            );
        }
        if let Some(negative_tags) = input.negative_tags.as_deref() {
            parameters.insert(
                "negativeTags".to_string(),
                Value::String(negative_tags.to_string()),
            );
        }
        let operation_type = if input.lyrics.is_some() {
            "lyrics_to_music"
        } else {
            "text_to_music"
        };
        let command = crate::create_command(
            &tenant_id(),
            &input.prompt,
            input.model.as_deref(),
            Value::Object(parameters),
            None,
        );
        let record = self
            .port
            .create_generation(modality_or_image("music"), operation_type, &command)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    #[tool(
        name = "generation.music.retrieve",
        description = "Retrieve a music generation (status plus track URLs) by generation id. Waits for completion by default (up to the waitTimeoutSeconds budget)."
    )]
    async fn music_retrieve(
        &self,
        Parameters(input): Parameters<GenerationRetrieveInput>,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        self.retrieve(input).await
    }
}

impl GenerationsMcpService {
    async fn retrieve(
        &self,
        input: crate::dto::GenerationRetrieveInput,
    ) -> Result<Json<crate::dto::GenerationsToolOutput>, Json<GenerationsMcpToolError>> {
        let wait = input.wait.unwrap_or(true);
        let budget = crate::wait::clamp_wait_seconds(input.wait_timeout_seconds);
        let record = if wait {
            crate::wait::wait_for_settlement(&self.port, &input.generation_id, budget)
                .await
                .map_err(|error| Json(tool_error(&error)))?
        } else {
            self.port
                .get_generation(&input.generation_id)
                .await
                .map_err(|error| Json(tool_error(&error)))?
        };
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    async fn results(
        &self,
        generation_id: &str,
    ) -> Result<
        Vec<sdkwork_intelligence_generations_service::domain::models::GenerationResult>,
        sdkwork_intelligence_generations_service::error::GenerationsError,
    > {
        let (items, _) = self
            .port
            .list_results(
                generation_id,
                sdkwork_intelligence_generations_service::ports::ListResultsParams {
                    generation_id: generation_id.to_string(),
                    cursor: None,
                    page_size: Some(20),
                },
            )
            .await?;
        Ok(items)
    }
}

fn tenant_id() -> String {
    std::env::var("GENERATIONS_MCP_TENANT_ID").unwrap_or_else(|_| "0".to_string())
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for GenerationsMcpService {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "sdkwork-generations-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Media generation tools: generation.image.create, generation.video.create, \
                 generation.video.extend, generation.video.avatar, generation.video.motion, \
                 generation.sound-effect.generate, generation.speech.create, \
                 generation.audio.transcribe, generation.audio.translate, \
                 generation.music.create. Async vendors return a generation id; the matching \
                 retrieve tool waits for completion by default and returns the finished \
                 results (or the in-flight snapshot once its wait budget expires).",
            )
    }

    async fn list_prompts(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        Ok(ListPromptsResult::default())
    }

    async fn list_resources(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::default())
    }
}
