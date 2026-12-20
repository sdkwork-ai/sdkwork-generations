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
        let (operation_type, parameters) = match crate::image_parameters(&input) {
            Ok(mapped) => mapped,
            Err(error) => return Err(Json(tool_error(&error))),
        };
        let command = crate::create_command(
            &tenant_id(),
            &input.prompt,
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation_with_key(modality_or_image("image"), &operation_type, &command, input.idempotency_key.as_deref())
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
        let (operation_type, parameters) = match crate::video_parameters(&input) {
            Ok(mapped) => mapped,
            Err(error) => return Err(Json(tool_error(&error))),
        };
        let command = crate::create_command(
            &tenant_id(),
            &input.prompt,
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation_with_key(modality_or_image("video"), &operation_type, &command, input.idempotency_key.as_deref())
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
        let parameters = match crate::video_extend_parameters(&input) {
            Ok(parameters) => parameters,
            Err(error) => return Err(Json(tool_error(&error))),
        };
        let command = crate::create_command(
            &tenant_id(),
            &input.prompt,
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation_with_key(modality_or_image("video"), "video_extend", &command, input.idempotency_key.as_deref())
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
        let mut parameters = match crate::avatar_video_parameters(&input) {
            Ok(parameters) => parameters,
            Err(error) => return Err(Json(tool_error(&error))),
        };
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
            .create_generation_with_key(modality_or_image("video"), "avatar_video", &command, input.idempotency_key.as_deref())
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
        let mut parameters = match crate::motion_mimicry_parameters(
            &input.reference_images,
            &input.reference_asset_ids,
            &input.reference_videos,
            &input.reference_assets,
        ) {
            Ok(parameters) => parameters,
            Err(error) => return Err(Json(tool_error(&error))),
        };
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
            .create_generation_with_key(modality_or_image("video"), "motion_mimicry", &command, input.idempotency_key.as_deref())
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
        let parameters = crate::speech_parameters(&input);
        let command = crate::create_command(
            &tenant_id(),
            &input.text,
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation_with_key(modality_or_image("voice"), "speech", &command, input.idempotency_key.as_deref())
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        let results = self
            .results(&record.id)
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(generation_payload(&record, &results)))
    }

    #[tool(
        name = "generation.speech.options",
        description = "List speech providers, models, selectable voices, vendor-managed voice libraries, and backend defaults."
    )]
    async fn speech_options(
        &self,
        Parameters(_input): Parameters<crate::dto::SpeechOptionsInput>,
    ) -> Result<Json<crate::dto::SpeechOptionsToolOutput>, Json<GenerationsMcpToolError>> {
        let options = self
            .port
            .list_speech_options()
            .await
            .map_err(|error| Json(tool_error(&error)))?;
        Ok(Json(crate::dto::SpeechOptionsToolOutput {
            options: serde_json::to_value(options).expect("speech options serialize to JSON"),
        }))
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
            crate::voice_analysis_parameters(&input.audio_url, input.language.as_deref(), input.response_format.as_deref());
        let command = crate::create_command(
            &tenant_id(),
            input.prompt.as_deref().unwrap_or_default(),
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation_with_key(modality_or_image("voice"), "transcription", &command, input.idempotency_key.as_deref())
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
            crate::voice_analysis_parameters(&input.audio_url, input.language.as_deref(), input.response_format.as_deref());
        let command = crate::create_command(
            &tenant_id(),
            input.prompt.as_deref().unwrap_or_default(),
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation_with_key(modality_or_image("voice"), "translation", &command, input.idempotency_key.as_deref())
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
            .create_generation_with_key(modality_or_image("sfx"), "sound_effects", &command, input.idempotency_key.as_deref())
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
        let (operation_type, parameters) = crate::music_parameters(&input);
        let command = crate::create_command(
            &tenant_id(),
            &input.prompt,
            input.model.as_deref(),
            parameters,
            None,
        );
        let record = self
            .port
            .create_generation_with_key(modality_or_image("music"), &operation_type, &command, input.idempotency_key.as_deref())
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
                 generation.speech.options, \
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
