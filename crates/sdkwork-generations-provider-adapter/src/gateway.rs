//! Typed gateway over the generated cloudrouter Rust SDK.
//!
//! [`MediaSdkGateway`] is the seam the vendor adapters depend on; the
//! production implementation wraps [`cloudrouter_open_sdk::SdkworkAiClient`].
//! Vendor surfaces that are not yet bound in the generated SDK (Kling image
//! generation, Volcengine image generation, Google Veo video generation) are
//! issued through the SDK's authenticated HTTP transport with request/response
//! models owned here.

use async_trait::async_trait;
use cloudrouter_open_sdk::models::{
    AlibabaImageGenerationRequest, AlibabaImageGenerationResponse, AlibabaSpeechRequest,
    AlibabaVideoGenerationRequest, AlibabaVideoGenerationResponse, AlibabaVideoGenerationTask,
    BlackForestLabsImageGenerationRequest, BlackForestLabsImageGenerationTask,
    BlackForestLabsVideoGenerationRequest, BlackForestLabsVideoGenerationTask,
    BytedanceImageGenerationRequest, BytedanceImageGenerationResponse, BytedanceSpeechRequest,
    BytedanceVideoGenerationTask, ElevenLabsMusicGenerationRequest,
    ElevenLabsSoundGenerationRequest, ElevenLabsSoundGenerationResponse,
    ElevenLabsTextToSpeechRequest, ElevenLabsTextToSpeechResponse, KlingAvatarCreateRequest,
    KlingImageGenerationRequest, KlingImageGenerationTask, KlingMotionControlRequest,
    KlingSoundGenerationRequest, KlingVideoGenerationRequest, KlingVideoGenerationTask,
    LumaVideoGenerationRequest, LumaVideoGenerationTask, MiniMaxMusicGenerationRequest,
    MiniMaxMusicGenerationResponse, MinimaxFileRetrieveResponse, MinimaxImageGenerationRequest,
    MinimaxImageGenerationResponse, MinimaxTextToSpeechRequest, MinimaxTextToSpeechResponse,
    MinimaxVideoGenerationRequest, MinimaxVideoGenerationTask, MurekaMusicGenerationRequest,
    MurekaMusicGenerationTask, OpenAiAudioTranscription, OpenAiAudioTranscriptionRequest,
    OpenAiAudioTranslation, OpenAiAudioTranslationRequest, OpenAiImageEditRequest,
    OpenAiImageGenerationRequest, OpenAiImageList, OpenAiSpeechCreateRequest, OpenAiVideo,
    OpenAiVideoCreateRequest, OpenAiVideoExtendRequest, OpenAiVoiceList,
    PixverseVideoGenerationRequest, PixverseVideoGenerationResponse, PixverseVideoGenerationTask,
    ProviderGeneratedMedia, ProviderTaskError, RunwayImageToVideoRequest, RunwayTask,
    RunwayTaskAccepted, RunwayTextToImageRequest, RunwayTextToVideoRequest, StabilityAudioRequest,
    StabilityImageGenerationRequest, StabilityImageGenerationResponse, SunoMusicGenerationRequest,
    SunoMusicGenerationResponse, SunoMusicGenerationTaskResponse, ViduAudioGenerationTask,
    ViduImageGenerationTask, ViduImageToVideoRequest, ViduReferenceToImageRequest,
    ViduReferenceToVideoRequest, ViduStartEndToVideoRequest, ViduTaskCreationsResponse,
    ViduTemplateRequest, ViduTemplateTask, ViduTextToAudioRequest, ViduTextToVideoRequest,
    ViduVideoGenerationTask, VolcengineContentGenerationTask,
    VolcengineContentGenerationTaskCreateRequest, VolcengineContentGenerationTaskCreateResponse,
    XaiDeferredImageResponse, XaiImageEditRequest, XaiImageGenerationRequest,
    XaiImageGenerationResponse, XaiVideoExtensionRequest, XaiVideoGenerationRequest,
    XaiVideoGenerationTask, XaiVideoStartResponse, ZhipuImageGenerationRequest,
    ZhipuImageGenerationResponse, ZhipuVideoGenerationRequest, ZhipuVideoGenerationTask,
};
use cloudrouter_open_sdk::{SdkworkAiClient, SdkworkError};
use sdkwork_utils_rust::caller_identity::CallerCredentials;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Connection settings for the cloudrouter media gateway.
#[derive(Debug, Clone)]
pub struct GatewaySettings {
    /// Cloudrouter open-api base URL (OpenAI-compatible gateway).
    pub base_url: String,
    /// API key used for account-pool routing.
    pub api_key: Option<String>,
    /// End-user auth token used for account routing (takes precedence).
    pub auth_token: Option<String>,
    /// Optional access token for dual-token routing.
    pub access_token: Option<String>,
}

impl GatewaySettings {
    /// Load gateway settings from the environment.
    ///
    /// These values are the **declared service identity** for caller-less
    /// (background/worker) dispatches only. A caller-bound dispatch carries the
    /// verified caller pair and never presents these values
    /// (`identity:service` — see [`media_credential_headers`]).
    ///
    /// `base_url` is the authored topology value only. It is deliberately
    /// **blank when unset**: `APP_SDK_INTEGRATION_SPEC.md` §5.2 forbids deriving
    /// an outbound base URL from this application's own ingress/bind value, and
    /// a compiled-in `http://127.0.0.1:<port>` default is exactly that loopback
    /// self-loop. The registry is consulted first at call time; when neither the
    /// registry nor this authored value yields an origin, client construction
    /// fails with the actionable diagnostic from
    /// [`sdkwork_utils_rust::service_base_url`] instead of silently dialling
    /// loopback.
    pub fn from_env() -> Self {
        Self {
            base_url: first_env(&[
                "SDKWORK_GENERATIONS_MEDIA_GATEWAY_BASE_URL",
                // Pre-rename migration alias (ENVIRONMENT_SPEC.md §5.1.2: an
                // unprefixed application key is a migration alias only).
                "GENERATIONS_MEDIA_GATEWAY_BASE_URL",
            ])
            .unwrap_or_default(),
            api_key: first_env(&[
                "SDKWORK_GENERATIONS_MEDIA_GATEWAY_API_KEY",
                "GENERATIONS_MEDIA_GATEWAY_API_KEY",
            ]),
            auth_token: first_env(&[
                "SDKWORK_GENERATIONS_MEDIA_GATEWAY_AUTH_TOKEN",
                "GENERATIONS_MEDIA_GATEWAY_AUTH_TOKEN",
            ]),
            access_token: first_env(&[
                "SDKWORK_GENERATIONS_MEDIA_GATEWAY_ACCESS_TOKEN",
                "GENERATIONS_MEDIA_GATEWAY_ACCESS_TOKEN",
            ]),
        }
    }
}

/// Reads the first declared, non-blank value among `keys` in precedence order.
fn first_env(keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| std::env::var(key).ok())
        .map(|value| value.trim().to_owned())
        .find(|value| !value.is_empty())
}

/// Vendor media SDK seam used by the generation providers.
#[async_trait]
#[allow(unused_variables)]
pub trait MediaSdkGateway: Send + Sync {
    /// Returns a gateway bound to the caller's verified dual credentials for
    /// one dispatch (`APP_SDK_INTEGRATION_SPEC.md` §5.2.1).
    ///
    /// A user-scoped generation call must authenticate as that user, never as
    /// the deployment. The bound handle keeps the same registry target and the
    /// same client pool, and its pooled clients are keyed by
    /// `(base URL, credential fingerprint)` so one caller's client can never be
    /// reused with another caller's tokens.
    fn with_caller(&self, caller: &CallerCredentials) -> Arc<dyn MediaSdkGateway>;

    /// Lists the Cloud Router voice catalog (all speech vendors, with metadata).
    async fn list_audio_voices(&self) -> Result<OpenAiVoiceList, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    // -- Image --------------------------------------------------------------

    async fn openai_create_image_generation(
        &self,
        body: &OpenAiImageGenerationRequest,
    ) -> Result<OpenAiImageList, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn openai_create_image_edit(
        &self,
        body: &OpenAiImageEditRequest,
    ) -> Result<OpenAiImageList, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn gemini_create_image_generation(
        &self,
        model: &str,
        body: &GeminiImageGenerationRequest,
    ) -> Result<GeminiImageGenerationResponse, SdkworkError> {
        let _ = (model, body);
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn minimax_create_image_generation(
        &self,
        body: &MinimaxImageGenerationRequest,
    ) -> Result<MinimaxImageGenerationResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn vidu_create_reference_to_image(
        &self,
        body: &ViduReferenceToImageRequest,
    ) -> Result<ViduImageGenerationTask, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn vidu_retrieve_image_creations(
        &self,
        task_id: &str,
    ) -> Result<ViduTaskCreationsResponse, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn kling_create_image_generation(
        &self,
        body: &KlingImageGenerationRequest,
    ) -> Result<ProviderImageGenerationTask, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn kling_retrieve_image_generation(
        &self,
        task_id: &str,
    ) -> Result<ProviderImageGenerationTask, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn volcengine_create_image_generation(
        &self,
        body: &VolcengineImageGenerationRequest,
    ) -> Result<VolcengineImageGenerationResponse, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn elevenlabs_create_sound_generation(
        &self,
        body: &ElevenLabsSoundGenerationRequest,
        output_format: Option<&str>,
    ) -> Result<ElevenLabsSoundGenerationResponse, SdkworkError> {
        let _ = (body, output_format);
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    /// Kling text-to-sound-effect (`POST /kling/v1/audio/text-to-audio`).
    async fn kling_create_text_to_audio(
        &self,
        body: &KlingSoundGenerationRequest,
    ) -> Result<KlingAudioTaskEnvelope, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    /// Kling sound-effect task query (`GET /kling/v1/audio/text-to-audio/{task_id}`).
    async fn kling_retrieve_text_to_audio(
        &self,
        task_id: &str,
    ) -> Result<KlingAudioTaskEnvelope, SdkworkError> {
        let _ = task_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    /// Vidu text-to-audio (`POST /vidu/ent/v2/text2audio`).
    async fn vidu_create_text_to_audio(
        &self,
        body: &ViduTextToAudioRequest,
    ) -> Result<ViduAudioGenerationTask, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    /// Vidu audio task query (`GET /vidu/ent/v2/tasks/{task_id}/creations`).
    async fn vidu_retrieve_audio_creations(
        &self,
        task_id: &str,
    ) -> Result<ViduTaskCreationsResponse, SdkworkError> {
        let _ = task_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    /// Stability AI Stable Audio text-to-audio (returns audio bytes).
    async fn stability_create_audio(
        &self,
        body: &StabilityAudioRequest,
    ) -> Result<Vec<u8>, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn elevenlabs_create_text_to_speech(
        &self,
        voice_id: &str,
        body: &ElevenLabsTextToSpeechRequest,
        output_format: Option<&str>,
    ) -> Result<ElevenLabsTextToSpeechResponse, SdkworkError> {
        let _ = (voice_id, body, output_format);
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn volcengine_create_speech(
        &self,
        body: &OpenAiSpeechCreateRequest,
    ) -> Result<Vec<u8>, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn minimax_create_music_generation(
        &self,
        body: &MiniMaxMusicGenerationRequest,
    ) -> Result<MiniMaxMusicGenerationResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    // -- Video --------------------------------------------------------------

    async fn openai_create_video(
        &self,
        body: &OpenAiVideoCreateRequest,
    ) -> Result<OpenAiVideo, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn openai_retrieve_video(&self, video_id: &str) -> Result<OpenAiVideo, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn openai_create_video_extension(
        &self,
        body: &OpenAiVideoExtendRequest,
    ) -> Result<OpenAiVideo, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn kling_create_video_generation(
        &self,
        body: &KlingVideoGenerationRequest,
    ) -> Result<KlingVideoGenerationTask, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn kling_retrieve_video_generation(
        &self,
        task_id: &str,
    ) -> Result<KlingVideoGenerationTask, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn kling_create_avatar(
        &self,
        body: &KlingAvatarCreateRequest,
    ) -> Result<KlingVideoGenerationTask, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn kling_create_motion_control(
        &self,
        body: &KlingMotionControlRequest,
    ) -> Result<KlingVideoGenerationTask, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn vidu_create_template(
        &self,
        body: &ViduTemplateRequest,
    ) -> Result<ViduTemplateTask, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn vidu_create_text_to_video(
        &self,
        body: &ViduTextToVideoRequest,
    ) -> Result<ViduVideoGenerationTask, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn vidu_create_image_to_video(
        &self,
        body: &ViduImageToVideoRequest,
    ) -> Result<ViduVideoGenerationTask, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn vidu_create_reference_to_video(
        &self,
        body: &ViduReferenceToVideoRequest,
    ) -> Result<ViduVideoGenerationTask, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn vidu_create_start_end_to_video(
        &self,
        body: &ViduStartEndToVideoRequest,
    ) -> Result<ViduVideoGenerationTask, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn vidu_retrieve_video_creations(
        &self,
        task_id: &str,
    ) -> Result<ViduTaskCreationsResponse, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn volcengine_create_video_task(
        &self,
        body: &VolcengineContentGenerationTaskCreateRequest,
    ) -> Result<VolcengineContentGenerationTaskCreateResponse, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    /// Posts a Seedance task body that already carries the render knobs
    /// (`resolution`/`ratio`/`duration`) as top-level fields. The generated
    /// request struct predates those fields, so the adapter serializes the
    /// typed request and merges the knobs before sending (official Volcengine
    /// Ark content-generation contract).
    async fn volcengine_create_video_task_body(
        &self,
        body: &serde_json::Value,
    ) -> Result<VolcengineContentGenerationTaskCreateResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn volcengine_retrieve_video_task(
        &self,
        task_id: &str,
    ) -> Result<VolcengineContentGenerationTask, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn gemini_create_video_generation(
        &self,
        model: &str,
        body: &GeminiVideoGenerationRequest,
    ) -> Result<GeminiVideoOperation, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn gemini_retrieve_video_operation(
        &self,
        operation_name: &str,
    ) -> Result<GeminiVideoOperation, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    // -- Music --------------------------------------------------------------

    async fn suno_create_music_generation(
        &self,
        body: &SunoMusicGenerationRequest,
    ) -> Result<SunoMusicGenerationResponse, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn suno_retrieve_music_generation(
        &self,
        task_id: &str,
    ) -> Result<SunoMusicGenerationTaskResponse, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn elevenlabs_create_music_generation(
        &self,
        body: &ElevenLabsMusicGenerationRequest,
        output_format: Option<&str>,
    ) -> Result<Vec<u8>, SdkworkError> {
        let _ = (body, output_format);
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn mureka_create_music_generation(
        &self,
        body: &MurekaMusicGenerationRequest,
    ) -> Result<MurekaMusicGenerationTask, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn mureka_retrieve_music_generation(
        &self,
        task_id: &str,
    ) -> Result<MurekaMusicGenerationTask, SdkworkError> {
        let _ = task_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    // -- Voice --------------------------------------------------------------

    async fn openai_create_speech(
        &self,
        body: &OpenAiSpeechCreateRequest,
    ) -> Result<Vec<u8>, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn minimax_create_text_to_speech(
        &self,
        body: &MinimaxTextToSpeechRequest,
    ) -> Result<MinimaxTextToSpeechResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn openai_create_transcription(
        &self,
        body: &OpenAiAudioTranscriptionRequest,
    ) -> Result<OpenAiAudioTranscription, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn openai_create_translation(
        &self,
        body: &OpenAiAudioTranslationRequest,
    ) -> Result<OpenAiAudioTranslation, SdkworkError> {
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    // -- Additional vendor media surfaces -----------------------------------

    async fn alibaba_create_image_generation(
        &self,
        body: &AlibabaImageGenerationRequest,
    ) -> Result<AlibabaImageGenerationResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn alibaba_retrieve_task(
        &self,
        task_id: &str,
    ) -> Result<AlibabaVideoGenerationTask, SdkworkError> {
        let _ = task_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn alibaba_create_video_generation(
        &self,
        body: &AlibabaVideoGenerationRequest,
    ) -> Result<AlibabaVideoGenerationResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn black_forest_labs_create_image_generation(
        &self,
        model: &str,
        body: &BlackForestLabsImageGenerationRequest,
    ) -> Result<BlackForestLabsImageGenerationTask, SdkworkError> {
        let _ = (model, body);
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn black_forest_labs_retrieve_result(
        &self,
        id: &str,
    ) -> Result<BlackForestLabsImageGenerationTask, SdkworkError> {
        let _ = id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn black_forest_labs_create_video_generation(
        &self,
        body: &BlackForestLabsVideoGenerationRequest,
    ) -> Result<BlackForestLabsVideoGenerationTask, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn runway_create_text_to_image(
        &self,
        body: &RunwayTextToImageRequest,
    ) -> Result<RunwayTaskAccepted, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn runway_create_text_to_video(
        &self,
        body: &RunwayTextToVideoRequest,
    ) -> Result<RunwayTaskAccepted, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn runway_create_image_to_video(
        &self,
        body: &RunwayImageToVideoRequest,
    ) -> Result<RunwayTaskAccepted, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn runway_retrieve_task(&self, task_id: &str) -> Result<RunwayTask, SdkworkError> {
        let _ = task_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn stability_create_image(
        &self,
        mode: &str,
        body: &StabilityImageGenerationRequest,
    ) -> Result<StabilityImageGenerationResponse, SdkworkError> {
        let _ = (mode, body);
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn xai_create_image_generation(
        &self,
        body: &XaiImageGenerationRequest,
    ) -> Result<XaiImageGenerationResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn xai_create_image_edit(
        &self,
        body: &XaiImageEditRequest,
    ) -> Result<XaiImageGenerationResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    /// Deferred xAI image poll (`GET /xai/v1/images/{request_id}`).
    async fn xai_retrieve_image(
        &self,
        request_id: &str,
    ) -> Result<XaiDeferredImageResponse, SdkworkError> {
        let _ = request_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn zhipu_create_image_generation(
        &self,
        body: &ZhipuImageGenerationRequest,
    ) -> Result<ZhipuImageGenerationResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn luma_create_video_generation(
        &self,
        body: &LumaVideoGenerationRequest,
    ) -> Result<LumaVideoGenerationTask, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn luma_retrieve_video_generation(
        &self,
        generation_id: &str,
    ) -> Result<LumaVideoGenerationTask, SdkworkError> {
        let _ = generation_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn minimax_create_video_generation(
        &self,
        body: &MinimaxVideoGenerationRequest,
    ) -> Result<MinimaxVideoGenerationTask, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn minimax_retrieve_video_generation(
        &self,
        task_id: &str,
    ) -> Result<MinimaxVideoGenerationTask, SdkworkError> {
        let _ = task_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn minimax_retrieve_file(
        &self,
        file_id: &str,
    ) -> Result<MinimaxFileRetrieveResponse, SdkworkError> {
        let _ = file_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn pixverse_create_video_generation(
        &self,
        body: &PixverseVideoGenerationRequest,
    ) -> Result<PixverseVideoGenerationResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn pixverse_retrieve_video_generation(
        &self,
        video_id: &str,
    ) -> Result<PixverseVideoGenerationTask, SdkworkError> {
        let _ = video_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn xai_create_video_generation(
        &self,
        body: &XaiVideoGenerationRequest,
    ) -> Result<XaiVideoStartResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn xai_create_video_extension(
        &self,
        body: &XaiVideoExtensionRequest,
    ) -> Result<XaiVideoStartResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn xai_retrieve_video_generation(
        &self,
        request_id: &str,
    ) -> Result<XaiVideoGenerationTask, SdkworkError> {
        let _ = request_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn zhipu_create_video_generation(
        &self,
        body: &ZhipuVideoGenerationRequest,
    ) -> Result<ZhipuVideoGenerationTask, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn zhipu_retrieve_video_generation(
        &self,
        task_id: &str,
    ) -> Result<ZhipuVideoGenerationTask, SdkworkError> {
        let _ = task_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn alibaba_create_speech(
        &self,
        body: &AlibabaSpeechRequest,
    ) -> Result<AlibabaSpeechEnvelope, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn bytedance_create_speech(
        &self,
        body: &BytedanceSpeechRequest,
    ) -> Result<Vec<u8>, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn bytedance_create_image_generation(
        &self,
        body: &BytedanceImageGenerationRequest,
    ) -> Result<BytedanceImageGenerationResponse, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn bytedance_create_video_task_body(
        &self,
        body: &serde_json::Value,
    ) -> Result<BytedanceVideoGenerationTask, SdkworkError> {
        let _ = body;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }

    async fn bytedance_retrieve_video_task(
        &self,
        task_id: &str,
    ) -> Result<BytedanceVideoGenerationTask, SdkworkError> {
        let _ = task_id;
        Err(SdkworkError::HttpStatus {
            status: 599,
            body: "gateway method not wired in this test double".to_string(),
        })
    }
}

/// Production gateway backed by the generated cloudrouter Rust SDK.
///
/// Every SDK call re-resolves the registry target (per-call load balancing in a
/// multi-process cluster) and reuses a pooled client per resolved base URL. A
/// new target is added to the pool instead of rewriting the only client
/// (`DISCOVERY_SPEC.md` §12.1, `APP_SDK_INTEGRATION_SPEC.md` §5.4). The
/// configured URL remains the degradation fallback.
pub struct CloudRouterMediaGateway {
    settings: GatewaySettings,
    clients: std::sync::Arc<
        std::sync::RwLock<std::collections::HashMap<String, std::sync::Arc<SdkworkAiClient>>>,
    >,
    /// Verified caller credentials for this handle; empty for a service-scoped
    /// (background/worker) dispatch that uses the declared deployment identity.
    caller: CallerCredentials,
}

impl CloudRouterMediaGateway {
    /// Build a gateway from explicit settings.
    pub fn new(settings: &GatewaySettings) -> Result<Self, MediaClientError> {
        let caller = CallerCredentials::default();
        let (key, client) = build_media_client(settings, &settings.base_url, &caller)?;
        let mut clients = std::collections::HashMap::new();
        clients.insert(key, client);
        Ok(Self {
            settings: settings.clone(),
            clients: std::sync::Arc::new(std::sync::RwLock::new(clients)),
            caller,
        })
    }

    /// Returns the pooled SDK client for the currently selected registry target
    /// and this handle's caller identity.
    ///
    /// Speaks [`SdkworkError`] because it is the only error type the
    /// [`MediaSdkGateway`] seam propagates; a resolution failure is rendered with
    /// [`MediaClientError::into_sdk`] so the diagnostic survives verbatim.
    fn client(&self) -> Result<std::sync::Arc<SdkworkAiClient>, SdkworkError> {
        self.client_result().map_err(MediaClientError::into_sdk)
    }

    /// Fallible core of [`Self::client`] with the precise error type.
    fn client_result(&self) -> Result<std::sync::Arc<SdkworkAiClient>, MediaClientError> {
        let desired = resolve_media_base_url(&self.settings.base_url)?;
        let key = client_key(&desired, &self.caller);
        if let Some(client) = self
            .clients
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .cloned()
        {
            return Ok(client);
        }
        let (key, client) = build_media_client(&self.settings, &desired, &self.caller)?;
        let mut clients = self
            .clients
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if clients.len() >= MAX_POOLED_MEDIA_CLIENTS {
            clients.clear();
        }
        clients.insert(key, std::sync::Arc::clone(&client));
        Ok(client)
    }

    /// The base URL this gateway currently targets (registry or authored).
    ///
    /// Returns an empty string when nothing resolves; use [`Self::try_base_url`]
    /// when the caller must distinguish "unresolved" from an origin.
    pub fn base_url(&self) -> String {
        self.try_base_url().unwrap_or_default()
    }

    /// Fallible form of [`Self::base_url`].
    ///
    /// # Errors
    ///
    /// Returns [`MediaClientError::BaseUrlUnresolved`] when neither the registry
    /// nor the authored topology value yields an origin.
    pub fn try_base_url(&self) -> Result<String, MediaClientError> {
        resolve_media_base_url(&self.settings.base_url)
    }

    /// Build a gateway from environment settings.
    pub fn from_env() -> Result<Self, MediaClientError> {
        Self::new(&GatewaySettings::from_env())
    }
}

/// Upper bound on the per-`(base URL, credential)` client pool. A bounded pool
/// that is cleared under pressure is preferable to unbounded per-caller growth.
const MAX_POOLED_MEDIA_CLIENTS: usize = 64;

/// Pool key: the resolved target plus a non-reversible credential fingerprint.
fn client_key(base_url: &str, caller: &CallerCredentials) -> String {
    format!("{base_url}|{}", caller.fingerprint())
}

/// Headers one media call authenticates with.
///
/// A caller-bound handle always carries **only** the caller's dual tokens
/// (`Authorization` bearer + `Access-Token`); a handle without a caller is a
/// background/worker dispatch and uses the explicitly declared deployment
/// identity from [`GatewaySettings`]. The two never mix: a caller-bound call
/// must not additionally present a process API key or service token
/// (`APP_SDK_INTEGRATION_SPEC.md` §5.2.1).
fn media_credential_headers(
    settings: &GatewaySettings,
    caller: &CallerCredentials,
) -> Vec<(&'static str, String)> {
    if !caller.is_empty() {
        return caller.wire_headers();
    }
    // Declared service identity for background/worker dispatch only.
    if let Some(api_key) = settings
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        // The gateway's open-api face classifies an `Authorization` bearer as
        // one half of a dual-token pair and rejects it without an Access-Token.
        // A server-to-server gateway API key must travel in `X-Api-Key`, which
        // selects the API-key authentication branch.
        return vec![("X-Api-Key", api_key.to_owned())];
    }
    let mut headers = Vec::new();
    if let Some(access_token) = settings
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        headers.push(("Access-Token", access_token.to_owned()));
    }
    if let Some(auth_token) = settings
        .auth_token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        headers.push(("Authorization", format!("Bearer {auth_token}")));
    }
    headers
}

fn build_media_client(
    settings: &GatewaySettings,
    configured_base_url: &str,
    caller: &CallerCredentials,
) -> Result<(String, std::sync::Arc<SdkworkAiClient>), MediaClientError> {
    // APP_SDK_INTEGRATION_SPEC.md §5.2: registry-first resolution through the
    // shared component. Order is healthy registry instance > authored topology
    // URL, and neither path ever derives loopback from our own bind. An empty
    // result is a bootstrap error naming the setting, not a silent local dial.
    let base_url = resolve_media_base_url(configured_base_url)?;
    let client = SdkworkAiClient::new_with_base_url(base_url.clone())?;
    for (name, value) in media_credential_headers(settings, caller) {
        client.set_header(name, value);
    }
    Ok((client_key(&base_url, caller), std::sync::Arc::new(client)))
}

/// Failure to obtain a media SDK client.
///
/// Base-URL resolution is a *configuration* outcome, not an SDK transport
/// failure, so it gets its own variant instead of being smuggled into
/// [`SdkworkError`] (a generated type owned by the SDK generator). The
/// [`MediaSdkGateway`] trait still speaks `SdkworkError` (its seam predates this
/// distinction and has ~100 methods); [`MediaClientError::into_sdk`] renders the
/// diagnostic into an SDK error only at that boundary, keeping the actionable
/// text intact.
#[derive(Debug, thiserror::Error)]
pub enum MediaClientError {
    /// No base URL could be resolved from the registry or the authored value.
    #[error("{0}")]
    BaseUrlUnresolved(String),
    /// The generated SDK client could not be constructed.
    #[error(transparent)]
    Sdk(#[from] SdkworkError),
}

impl MediaClientError {
    /// Renders this error into the SDK's error type for the trait boundary.
    fn into_sdk(self) -> SdkworkError {
        match self {
            Self::Sdk(error) => error,
            // `HttpStatus` is the SDK's only string-carrying transport variant;
            // the status is 0 because no request was dispatched.
            Self::BaseUrlUnresolved(message) => SdkworkError::HttpStatus {
                status: 0,
                body: message,
            },
        }
    }
}

/// Deployment-profile keys this adapter accepts, in precedence order.
///
/// `ENVIRONMENT_SPEC.md` §5.1.2 makes `SDKWORK_<APPLICATION_CODE>_DEPLOYMENT_PROFILE`
/// the application-scoped canonical key; `SDKWORK_DEPLOYMENT_PROFILE` is the generic
/// SDKWork identity key a materializer may also emit. This application's `etc/`
/// topology emits **only** the scoped form, so reading the generic key alone would
/// silently see "no profile declared" in every deployment.
const DEPLOYMENT_PROFILE_KEYS: [&str; 2] = [
    "SDKWORK_GENERATIONS_DEPLOYMENT_PROFILE",
    "SDKWORK_DEPLOYMENT_PROFILE",
];

/// Authored topology key for the platform API gateway origin.
///
/// Every `etc/topology/cloud.*.env` declares it; standalone profiles declare none.
/// Reading it restores the "authored topology URL" tier of
/// `APP_SDK_INTEGRATION_SPEC.md` §5.2 instead of leaving it as dead configuration.
const PLATFORM_API_GATEWAY_URL_KEY: &str = "SDKWORK_GENERATIONS_PLATFORM_API_GATEWAY_HTTP_URL";

/// Reads the declared deployment profile from the environment.
fn declared_deployment_profile() -> Option<String> {
    DEPLOYMENT_PROFILE_KEYS
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Reads the authored platform gateway origin from the environment.
fn authored_platform_gateway_url() -> Option<String> {
    normalize_non_empty(&std::env::var(PLATFORM_API_GATEWAY_URL_KEY).unwrap_or_default())
}

/// Trims an authored value and treats blank as absent (`§5.2` value normalization).
fn normalize_non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Resolves the cloudrouter open-api origin for one SDK call.
///
/// `try_base_url` publishes the same value so a caller can log the provenance.
fn resolve_media_base_url(configured_base_url: &str) -> Result<String, MediaClientError> {
    resolve_media_base_url_with(
        normalize_non_empty(configured_base_url),
        authored_platform_gateway_url(),
        declared_deployment_profile().as_deref(),
    )
}

/// Pure form of [`resolve_media_base_url`]: the caller supplies the already-read
/// environment so the decision is testable without mutating process state.
fn resolve_media_base_url_with(
    explicit: Option<String>,
    authored: Option<String>,
    deployment_profile: Option<&str>,
) -> Result<String, MediaClientError> {
    use sdkwork_utils_rust::service_base_url::{
        resolve, BaseUrlSource, ServiceBaseUrlRequest, ServiceMode,
    };
    let _ = deployment_profile;

    // This adapter always reaches CloudRouter through the generated open-api
    // SDK, so it always consumes an HTTP surface. A standalone gateway composes
    // CloudRouter in-process, but it registers that surface (and its open-api
    // alias) in the HTTP service registry before dependency assemblies build
    // their clients, and embedded consumers are expected to resolve those
    // registered endpoints. Short-circuiting to `EmbeddedInProcess` here would
    // leave every standalone provider registry empty and ignore all replicas.
    // Keeping `Split` mode makes the registry the authoritative, load-balanced
    // target; the explicit override and authored origin remain fallback tiers.
    let mode = ServiceMode::Split;
    // Precedence (APP_SDK_INTEGRATION_SPEC 搂5.2): explicit per-surface
    // override > healthy registry instance > authored topology URL. The
    // registry is the authoritative path for standalone and split deployments
    // alike; the other tiers only cover registry absence or operator overrides.
    let resolved = resolve(
        &ServiceBaseUrlRequest::new("cloudrouter", mode)
            .with_explicit_override(explicit)
            .with_authored_public_url(authored),
    );
    let Some(base_url) = resolved
        .base_url()
        .map(str::to_owned)
        .filter(|value| !value.trim().is_empty())
    else {
        return Err(MediaClientError::BaseUrlUnresolved(
            "cloudrouter open-api base URL is unresolved: set \
             SDKWORK_GENERATIONS_MEDIA_GATEWAY_BASE_URL, or make a healthy `cloudrouter` instance \
             discoverable in the HTTP service registry (SDKWORK_DISCOVERY_DATABASE_URL / \
             SDKWORK_DATABASE_URL). No loopback origin is derived by design."
                .to_owned(),
        ));
    };
    match resolved.source() {
        BaseUrlSource::Registry => {
            tracing::debug!(%base_url, "media gateway resolved through the HTTP service registry");
        }
        _ => {
            tracing::debug!(%base_url, "media gateway resolved from an explicit override or authored topology URL")
        }
    }
    Ok(base_url)
}

#[async_trait]
impl MediaSdkGateway for CloudRouterMediaGateway {
    fn with_caller(&self, caller: &CallerCredentials) -> Arc<dyn MediaSdkGateway> {
        Arc::new(CloudRouterMediaGateway {
            settings: self.settings.clone(),
            clients: Arc::clone(&self.clients),
            caller: caller.clone(),
        })
    }

    async fn list_audio_voices(&self) -> Result<OpenAiVoiceList, SdkworkError> {
        self.client()?
            .audio()
            .list_voices(None, None, None, None)
            .await
    }

    async fn openai_create_image_generation(
        &self,
        body: &OpenAiImageGenerationRequest,
    ) -> Result<OpenAiImageList, SdkworkError> {
        self.client()?.images().create_generation(body).await
    }

    async fn openai_create_image_edit(
        &self,
        body: &OpenAiImageEditRequest,
    ) -> Result<OpenAiImageList, SdkworkError> {
        self.client()?.images().create_edit(body).await
    }

    async fn gemini_create_image_generation(
        &self,
        model: &str,
        body: &GeminiImageGenerationRequest,
    ) -> Result<GeminiImageGenerationResponse, SdkworkError> {
        // The wired Gemini image ingress is the vendor-native
        // `/google/v1beta/models/{model}:generateImages` face (the
        // `/nano-banana/...` aggregator face is contract-published but the
        // routing contract declares it unrouted). The path must reach the
        // gateway verbatim — `ai_path` would prepend the OpenAI `/v1` prefix
        // and the gateway would classify the call as an unknown
        // OpenAI-compatible route.
        let path = format!(
            "/google/v1beta/models/{}:generateImages",
            encode_path_segment(model)
        );
        self.client()?
            .http_client()
            .post(&path, Some(body), None, None, Some("application/json"))
            .await
    }

    async fn minimax_create_image_generation(
        &self,
        body: &MinimaxImageGenerationRequest,
    ) -> Result<MinimaxImageGenerationResponse, SdkworkError> {
        self.client()?
            .images_minimax()
            .create_v1_image_generation(body)
            .await
    }

    async fn vidu_create_reference_to_image(
        &self,
        body: &ViduReferenceToImageRequest,
    ) -> Result<ViduImageGenerationTask, SdkworkError> {
        self.client()?
            .images_vidu()
            .create_ent_v2_reference2image(body)
            .await
    }

    async fn vidu_retrieve_image_creations(
        &self,
        task_id: &str,
    ) -> Result<ViduTaskCreationsResponse, SdkworkError> {
        self.client()?
            .videos_vidu()
            .list_ent_v2_tasks_creations(task_id)
            .await
    }

    async fn kling_create_image_generation(
        &self,
        body: &KlingImageGenerationRequest,
    ) -> Result<ProviderImageGenerationTask, SdkworkError> {
        // The generated SDK owns the Kling image surface
        // (`POST /kling/v1/images/generations`). It answers the contract's
        // wrapped task envelope `{ code, data: { task_id, task_status,
        // task_result } }`; the raw HTTP call previously returned that envelope
        // as a flat `ProviderImageGenerationTask`, so `task_id`/`images` were
        // always missing and every Kling image command failed.
        let task = self
            .client()?
            .images_kling()
            .create_v1_images_generation(body)
            .await?;
        Ok(provider_image_task_from_kling(task))
    }

    async fn kling_retrieve_image_generation(
        &self,
        task_id: &str,
    ) -> Result<ProviderImageGenerationTask, SdkworkError> {
        let task = self.client()?.images_kling().list_v1_tasks(task_id).await?;
        Ok(provider_image_task_from_kling(task))
    }

    async fn volcengine_create_image_generation(
        &self,
        body: &VolcengineImageGenerationRequest,
    ) -> Result<VolcengineImageGenerationResponse, SdkworkError> {
        // Volcengine Ark's image surface is `/api/v3/...` under the
        // `/volcengine` namespace — no OpenAI `/v1` prefix (`ai_path` would
        // misroute the call onto the openai pipeline face).
        self.client()?
            .http_client()
            .post(
                "/volcengine/api/v3/images/generations",
                Some(body),
                None,
                None,
                Some("application/json"),
            )
            .await
    }

    async fn elevenlabs_create_sound_generation(
        &self,
        body: &ElevenLabsSoundGenerationRequest,
        output_format: Option<&str>,
    ) -> Result<ElevenLabsSoundGenerationResponse, SdkworkError> {
        self.client()?
            .audio_elevenlabs()
            .create_v1_sound_generation(body, output_format)
            .await
    }

    async fn kling_create_text_to_audio(
        &self,
        body: &KlingSoundGenerationRequest,
    ) -> Result<KlingAudioTaskEnvelope, SdkworkError> {
        // The generated SDK model for this endpoint types `data` as a flat
        // string map, which cannot carry Kling's nested `task_result.audios`;
        // this envelope is owned by the adapter and issued through the SDK's
        // authenticated HTTP transport, like the Volcengine image and Gemini
        // video surfaces.
        self.client()?
            .http_client()
            .post(
                "/kling/v1/audio/text-to-audio",
                Some(body),
                None,
                None,
                Some("application/json"),
            )
            .await
    }

    async fn kling_retrieve_text_to_audio(
        &self,
        task_id: &str,
    ) -> Result<KlingAudioTaskEnvelope, SdkworkError> {
        let path = format!(
            "/kling/v1/audio/text-to-audio/{}",
            encode_path_segment(task_id)
        );
        self.client()?.http_client().get(&path, None, None).await
    }

    async fn vidu_create_text_to_audio(
        &self,
        body: &ViduTextToAudioRequest,
    ) -> Result<ViduAudioGenerationTask, SdkworkError> {
        self.client()?
            .audio_vidu()
            .create_ent_v2_text2audio(body)
            .await
    }

    async fn vidu_retrieve_audio_creations(
        &self,
        task_id: &str,
    ) -> Result<ViduTaskCreationsResponse, SdkworkError> {
        // Vidu's audio task shares the video task query surface; the same
        // `/ent/v2/tasks/{task_id}/creations` endpoint answers both, so a
        // separate query method would be a duplicate call path.
        self.client()?
            .videos_vidu()
            .list_ent_v2_tasks_creations(task_id)
            .await
    }

    async fn stability_create_audio(
        &self,
        body: &StabilityAudioRequest,
    ) -> Result<Vec<u8>, SdkworkError> {
        self.client()?
            .audio_stability_ai()
            .create_text_to_audio(body)
            .await
    }

    async fn elevenlabs_create_text_to_speech(
        &self,
        voice_id: &str,
        body: &ElevenLabsTextToSpeechRequest,
        output_format: Option<&str>,
    ) -> Result<ElevenLabsTextToSpeechResponse, SdkworkError> {
        self.client()?
            .audio_elevenlabs()
            .create_v1_text_to_speech(voice_id, body, output_format)
            .await
    }

    async fn volcengine_create_speech(
        &self,
        body: &OpenAiSpeechCreateRequest,
    ) -> Result<Vec<u8>, SdkworkError> {
        self.client()?
            .audio_volcengine()
            .create_api_v3_audio_speech(body)
            .await
    }

    async fn minimax_create_music_generation(
        &self,
        body: &MiniMaxMusicGenerationRequest,
    ) -> Result<MiniMaxMusicGenerationResponse, SdkworkError> {
        self.client()?
            .music_minimax()
            .create_v1_music_generation(body)
            .await
    }

    async fn openai_create_video(
        &self,
        body: &OpenAiVideoCreateRequest,
    ) -> Result<OpenAiVideo, SdkworkError> {
        self.client()?.video().create(body).await
    }

    async fn openai_retrieve_video(&self, video_id: &str) -> Result<OpenAiVideo, SdkworkError> {
        self.client()?.video().retrieve(video_id).await
    }

    async fn openai_create_video_extension(
        &self,
        body: &OpenAiVideoExtendRequest,
    ) -> Result<OpenAiVideo, SdkworkError> {
        self.client()?.video().create_extension(body).await
    }

    async fn kling_create_video_generation(
        &self,
        body: &KlingVideoGenerationRequest,
    ) -> Result<KlingVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_kling()
            .create_v1_videos_generation(body)
            .await
    }

    async fn kling_retrieve_video_generation(
        &self,
        task_id: &str,
    ) -> Result<KlingVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_kling()
            .list_v1_videos_generations(task_id)
            .await
    }

    async fn kling_create_avatar(
        &self,
        body: &KlingAvatarCreateRequest,
    ) -> Result<KlingVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_kling()
            .create_v1_videos_avatar(body)
            .await
    }

    async fn kling_create_motion_control(
        &self,
        body: &KlingMotionControlRequest,
    ) -> Result<KlingVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_kling()
            .create_v1_videos_motion_control(body)
            .await
    }

    async fn vidu_create_template(
        &self,
        body: &ViduTemplateRequest,
    ) -> Result<ViduTemplateTask, SdkworkError> {
        self.client()?
            .videos_vidu()
            .create_ent_v2_template(body)
            .await
    }

    async fn vidu_create_text_to_video(
        &self,
        body: &ViduTextToVideoRequest,
    ) -> Result<ViduVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_vidu()
            .create_ent_v2_text2video(body)
            .await
    }

    async fn vidu_create_image_to_video(
        &self,
        body: &ViduImageToVideoRequest,
    ) -> Result<ViduVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_vidu()
            .create_ent_v2_img2video(body)
            .await
    }

    async fn vidu_create_reference_to_video(
        &self,
        body: &ViduReferenceToVideoRequest,
    ) -> Result<ViduVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_vidu()
            .create_ent_v2_reference2video(body)
            .await
    }

    async fn vidu_create_start_end_to_video(
        &self,
        body: &ViduStartEndToVideoRequest,
    ) -> Result<ViduVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_vidu()
            .create_ent_v2_start_end2video(body)
            .await
    }

    async fn vidu_retrieve_video_creations(
        &self,
        task_id: &str,
    ) -> Result<ViduTaskCreationsResponse, SdkworkError> {
        self.client()?
            .videos_vidu()
            .list_ent_v2_tasks_creations(task_id)
            .await
    }

    async fn volcengine_create_video_task(
        &self,
        body: &VolcengineContentGenerationTaskCreateRequest,
    ) -> Result<VolcengineContentGenerationTaskCreateResponse, SdkworkError> {
        self.client()?
            .videos_volcengine()
            .create_api_v3_contents_generations_task(body)
            .await
    }

    async fn volcengine_create_video_task_body(
        &self,
        body: &serde_json::Value,
    ) -> Result<VolcengineContentGenerationTaskCreateResponse, SdkworkError> {
        // The `/volcengine` namespace must reach the gateway verbatim, exactly
        // like `/google`: `ai_path` would prepend the OpenAI `/v1` prefix.
        self.client()?
            .http_client()
            .post(
                "/volcengine/api/v3/contents/generations/tasks",
                Some(body),
                None,
                None,
                Some("application/json"),
            )
            .await
    }

    async fn volcengine_retrieve_video_task(
        &self,
        task_id: &str,
    ) -> Result<VolcengineContentGenerationTask, SdkworkError> {
        self.client()?
            .videos_volcengine()
            .list_api_v3_contents_generations_tasks(task_id)
            .await
    }

    async fn gemini_create_video_generation(
        &self,
        model: &str,
        body: &GeminiVideoGenerationRequest,
    ) -> Result<GeminiVideoOperation, SdkworkError> {
        let path = format!(
            "/google/v1beta/models/{}:generateVideos",
            encode_path_segment(model)
        );
        // The `/google` namespace must reach the gateway verbatim: `ai_path`
        // would prepend the OpenAI `/v1` prefix and the gateway would classify
        // the call as an unknown OpenAI-compatible route.
        self.client()?
            .http_client()
            .post(&path, Some(body), None, None, Some("application/json"))
            .await
    }

    async fn gemini_retrieve_video_operation(
        &self,
        operation_name: &str,
    ) -> Result<GeminiVideoOperation, SdkworkError> {
        // The long-running operation name is a relative resource path
        // (`models/{model}/operations/{id}`); its separators must survive.
        let path = format!(
            "/google/v1beta/{}",
            operation_name.trim().trim_start_matches('/')
        );
        self.client()?.http_client().get(&path, None, None).await
    }

    async fn suno_create_music_generation(
        &self,
        body: &SunoMusicGenerationRequest,
    ) -> Result<SunoMusicGenerationResponse, SdkworkError> {
        self.client()?
            .music_suno()
            .create_v1_music_generation(body)
            .await
    }

    async fn suno_retrieve_music_generation(
        &self,
        task_id: &str,
    ) -> Result<SunoMusicGenerationTaskResponse, SdkworkError> {
        self.client()?
            .music_suno()
            .list_v1_music_generations(task_id)
            .await
    }

    async fn elevenlabs_create_music_generation(
        &self,
        body: &ElevenLabsMusicGenerationRequest,
        output_format: Option<&str>,
    ) -> Result<Vec<u8>, SdkworkError> {
        self.client()?
            .music_elevenlabs()
            .create_v1_music(body, output_format)
            .await
    }

    async fn mureka_create_music_generation(
        &self,
        body: &MurekaMusicGenerationRequest,
    ) -> Result<MurekaMusicGenerationTask, SdkworkError> {
        self.client()?
            .music_mureka()
            .create_v1_song_generate(body)
            .await
    }

    async fn mureka_retrieve_music_generation(
        &self,
        task_id: &str,
    ) -> Result<MurekaMusicGenerationTask, SdkworkError> {
        self.client()?
            .music_mureka()
            .list_v1_song_query(task_id)
            .await
    }

    async fn openai_create_speech(
        &self,
        body: &OpenAiSpeechCreateRequest,
    ) -> Result<Vec<u8>, SdkworkError> {
        self.client()?.audio().create_speech(body).await
    }

    async fn minimax_create_text_to_speech(
        &self,
        body: &MinimaxTextToSpeechRequest,
    ) -> Result<MinimaxTextToSpeechResponse, SdkworkError> {
        self.client()?.audio_minimax().create_v1_t2a_v(body).await
    }

    async fn openai_create_transcription(
        &self,
        body: &OpenAiAudioTranscriptionRequest,
    ) -> Result<OpenAiAudioTranscription, SdkworkError> {
        self.client()?.audio().create_transcription(body).await
    }

    async fn openai_create_translation(
        &self,
        body: &OpenAiAudioTranslationRequest,
    ) -> Result<OpenAiAudioTranslation, SdkworkError> {
        self.client()?.audio().create_translation(body).await
    }

    // -- Additional vendor media surfaces -----------------------------------

    async fn alibaba_create_image_generation(
        &self,
        body: &AlibabaImageGenerationRequest,
    ) -> Result<AlibabaImageGenerationResponse, SdkworkError> {
        self.client()?
            .images_alibaba()
            .create_api_v1_services_aigc_text2image_image_synthesi(body, "enable")
            .await
    }

    async fn alibaba_retrieve_task(
        &self,
        task_id: &str,
    ) -> Result<AlibabaVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_alibaba()
            .list_api_v1_tasks(task_id)
            .await
    }

    async fn alibaba_create_video_generation(
        &self,
        body: &AlibabaVideoGenerationRequest,
    ) -> Result<AlibabaVideoGenerationResponse, SdkworkError> {
        self.client()?
            .videos_alibaba()
            .create_api_v1_services_aigc_video_generation_video_synthesi(body, "enable")
            .await
    }

    async fn black_forest_labs_create_image_generation(
        &self,
        model: &str,
        body: &BlackForestLabsImageGenerationRequest,
    ) -> Result<BlackForestLabsImageGenerationTask, SdkworkError> {
        self.client()?
            .images_black_forest_labs()
            .create_flux_model(model, body)
            .await
    }

    async fn black_forest_labs_retrieve_result(
        &self,
        id: &str,
    ) -> Result<BlackForestLabsImageGenerationTask, SdkworkError> {
        self.client()?
            .images_black_forest_labs()
            .list_get_result(Some(id))
            .await
    }

    async fn black_forest_labs_create_video_generation(
        &self,
        body: &BlackForestLabsVideoGenerationRequest,
    ) -> Result<BlackForestLabsVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_black_forest_labs()
            .create_flux_3_video(body)
            .await
    }

    async fn runway_create_text_to_image(
        &self,
        body: &RunwayTextToImageRequest,
    ) -> Result<RunwayTaskAccepted, SdkworkError> {
        self.client()?
            .images_runway()
            .create_v1_text_to_image(body, RUNWAY_API_VERSION)
            .await
    }

    async fn runway_create_text_to_video(
        &self,
        body: &RunwayTextToVideoRequest,
    ) -> Result<RunwayTaskAccepted, SdkworkError> {
        self.client()?
            .videos_runway()
            .create_v1_text_to_video(body, RUNWAY_API_VERSION)
            .await
    }

    async fn runway_create_image_to_video(
        &self,
        body: &RunwayImageToVideoRequest,
    ) -> Result<RunwayTaskAccepted, SdkworkError> {
        self.client()?
            .videos_runway()
            .create_v1_image_to_video(body, RUNWAY_API_VERSION)
            .await
    }

    async fn runway_retrieve_task(&self, task_id: &str) -> Result<RunwayTask, SdkworkError> {
        self.client()?
            .images_runway()
            .list_v1_tasks(task_id, RUNWAY_API_VERSION)
            .await
    }

    async fn stability_create_image(
        &self,
        mode: &str,
        body: &StabilityImageGenerationRequest,
    ) -> Result<StabilityImageGenerationResponse, SdkworkError> {
        self.client()?
            .images_stability_ai()
            .create_generate(mode, body, "application/json")
            .await
    }

    async fn xai_create_image_generation(
        &self,
        body: &XaiImageGenerationRequest,
    ) -> Result<XaiImageGenerationResponse, SdkworkError> {
        self.client()?
            .images_xai()
            .create_v1_images_generation(body)
            .await
    }

    async fn xai_create_image_edit(
        &self,
        body: &XaiImageEditRequest,
    ) -> Result<XaiImageGenerationResponse, SdkworkError> {
        self.client()?
            .images_xai()
            .create_v1_images_edit(body)
            .await
    }

    async fn xai_retrieve_image(
        &self,
        request_id: &str,
    ) -> Result<XaiDeferredImageResponse, SdkworkError> {
        self.client()?.images_xai().list_v1_images(request_id).await
    }

    async fn zhipu_create_image_generation(
        &self,
        body: &ZhipuImageGenerationRequest,
    ) -> Result<ZhipuImageGenerationResponse, SdkworkError> {
        self.client()?
            .images_zhipu()
            .create_api_paas_v4_images_generation(body)
            .await
    }

    async fn luma_create_video_generation(
        &self,
        body: &LumaVideoGenerationRequest,
    ) -> Result<LumaVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_luma_ai()
            .create_generations(body)
            .await
    }

    async fn luma_retrieve_video_generation(
        &self,
        generation_id: &str,
    ) -> Result<LumaVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_luma_ai()
            .retrieve_generations(generation_id)
            .await
    }

    async fn minimax_create_video_generation(
        &self,
        body: &MinimaxVideoGenerationRequest,
    ) -> Result<MinimaxVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_minimax()
            .create_v1_video_generation(body)
            .await
    }

    async fn minimax_retrieve_video_generation(
        &self,
        task_id: &str,
    ) -> Result<MinimaxVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_minimax()
            .list_v1_query_video_generation(Some(task_id))
            .await
    }

    async fn minimax_retrieve_file(
        &self,
        file_id: &str,
    ) -> Result<MinimaxFileRetrieveResponse, SdkworkError> {
        self.client()?
            .videos_minimax()
            .list_v1_files_retrieve(Some(file_id))
            .await
    }

    async fn pixverse_create_video_generation(
        &self,
        body: &PixverseVideoGenerationRequest,
    ) -> Result<PixverseVideoGenerationResponse, SdkworkError> {
        let trace_id = uuid::Uuid::new_v4().to_string();
        self.client()?
            .videos_pixverse()
            .create_openapi_v2_video_text_generate(body, &trace_id)
            .await
    }

    async fn pixverse_retrieve_video_generation(
        &self,
        video_id: &str,
    ) -> Result<PixverseVideoGenerationTask, SdkworkError> {
        let trace_id = uuid::Uuid::new_v4().to_string();
        self.client()?
            .videos_pixverse()
            .list_openapi_v2_video_result(video_id, &trace_id)
            .await
    }

    async fn xai_create_video_generation(
        &self,
        body: &XaiVideoGenerationRequest,
    ) -> Result<XaiVideoStartResponse, SdkworkError> {
        self.client()?
            .videos_xai()
            .create_v1_videos_generation(body)
            .await
    }

    async fn xai_create_video_extension(
        &self,
        body: &XaiVideoExtensionRequest,
    ) -> Result<XaiVideoStartResponse, SdkworkError> {
        self.client()?
            .videos_xai()
            .create_v1_videos_extension(body)
            .await
    }

    async fn xai_retrieve_video_generation(
        &self,
        request_id: &str,
    ) -> Result<XaiVideoGenerationTask, SdkworkError> {
        self.client()?.videos_xai().list_v1_videos(request_id).await
    }

    async fn zhipu_create_video_generation(
        &self,
        body: &ZhipuVideoGenerationRequest,
    ) -> Result<ZhipuVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_zhipu()
            .create_api_paas_v4_videos_generation(body)
            .await
    }

    async fn zhipu_retrieve_video_generation(
        &self,
        task_id: &str,
    ) -> Result<ZhipuVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_zhipu()
            .list_api_paas_v4_async_result(task_id)
            .await
    }

    async fn alibaba_create_speech(
        &self,
        body: &AlibabaSpeechRequest,
    ) -> Result<AlibabaSpeechEnvelope, SdkworkError> {
        // Raw transport on the authenticated SDK client: the generated model
        // flattens the nested `output.audio.url` envelope (see the local
        // `AlibabaSpeechEnvelope` definition).
        self.client()?
            .http_client()
            .post(
                "/alibaba/api/v1/services/audio/tts/SpeechSynthesizer",
                Some(body),
                None,
                None,
                Some("application/json"),
            )
            .await
    }

    async fn bytedance_create_speech(
        &self,
        body: &BytedanceSpeechRequest,
    ) -> Result<Vec<u8>, SdkworkError> {
        // Seed TTS answers NDJSON frames of base64 audio; the generated unary
        // model would read only one JSON value. Fetch the raw body through the
        // authenticated SDK transport and join the frames into one audio file.
        let request_id = uuid::Uuid::new_v4().to_string();
        let headers = std::collections::HashMap::from([
            ("X-Api-Resource-Id".to_string(), "seed-tts-2.0".to_string()),
            ("X-Api-Request-Id".to_string(), request_id),
        ]);
        let bytes = self
            .client()?
            .http_client()
            .request_bytes(
                reqwest::Method::POST,
                "/bytedance/api/v3/tts/unidirectional",
                Some(body),
                None,
                Some(&headers),
                Some("application/json"),
                false,
                false,
            )
            .await?;
        bytedance_audio_from_frames(&bytes)
    }

    async fn bytedance_create_image_generation(
        &self,
        body: &BytedanceImageGenerationRequest,
    ) -> Result<BytedanceImageGenerationResponse, SdkworkError> {
        self.client()?
            .images_bytedance()
            .create_api_v3_images_generation(body)
            .await
    }

    async fn bytedance_create_video_task_body(
        &self,
        body: &serde_json::Value,
    ) -> Result<BytedanceVideoGenerationTask, SdkworkError> {
        self.client()?
            .http_client()
            .post(
                "/bytedance/api/v3/contents/generations/tasks",
                Some(body),
                None,
                None,
                Some("application/json"),
            )
            .await
    }

    async fn bytedance_retrieve_video_task(
        &self,
        task_id: &str,
    ) -> Result<BytedanceVideoGenerationTask, SdkworkError> {
        self.client()?
            .videos_bytedance()
            .list_api_v3_contents_generations_tasks(task_id)
            .await
    }
}

/// Runway API version header required on every Runway call.
const RUNWAY_API_VERSION: &str = "2024-11-06";

/// Join the NDJSON audio frames of a ByteDance Seed TTS response.
///
/// Every frame is `{ code, data, message, sequence }`; `data` carries a base64
/// audio chunk and frame code `20000000` marks the final frame. Any other
/// non-zero code is a provider failure.
fn bytedance_audio_from_frames(bytes: &[u8]) -> Result<Vec<u8>, SdkworkError> {
    use base64::Engine as _;
    let text = String::from_utf8_lossy(bytes);
    let mut frames: Vec<(i64, String)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let payload = line.strip_prefix("data:").map(str::trim).unwrap_or(line);
        if payload == "[DONE]" {
            break;
        }
        let Ok(frame) = serde_json::from_str::<serde_json::Value>(payload) else {
            continue;
        };
        if let Some(code) = frame.get("code").and_then(serde_json::Value::as_i64) {
            if code != 0 && code != 20_000_000 {
                return Err(SdkworkError::HttpStatus {
                    status: 502,
                    body: format!(
                        "bytedance speech frame error {code}: {}",
                        frame
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                    ),
                });
            }
        }
        if let Some(data) = frame
            .get("data")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|data| !data.is_empty())
        {
            let sequence = frame
                .get("sequence")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            frames.push((sequence, data.to_string()));
        }
    }
    if frames.is_empty() {
        return Err(SdkworkError::HttpStatus {
            status: 502,
            body: "bytedance speech returned no audio frames".to_string(),
        });
    }
    frames.sort_by_key(|(sequence, _)| *sequence);
    let mut audio = Vec::new();
    for (_, data) in frames {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(data.as_bytes())
            .map_err(|error| SdkworkError::HttpStatus {
                status: 502,
                body: format!("bytedance speech frame was not valid base64: {error}"),
            })?;
        audio.extend_from_slice(&decoded);
    }
    if audio.is_empty() {
        return Err(SdkworkError::HttpStatus {
            status: 502,
            body: "bytedance speech returned empty audio".to_string(),
        });
    }
    Ok(audio)
}

/// One Veo generation instance in the Gemini `generateVideos` envelope.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiVideoInstance {
    pub prompt: String,
    /// Optional reference image. The Gemini API expects base64-encoded bytes
    /// (`image.bytesBase64Encoded`); the generations command plane carries
    /// image URLs only, so image-to-video instances are rejected upstream of
    /// this envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<serde_json::Value>,
}

/// Tuning parameters for a Veo generation request.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiVideoParameters {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "aspectRatio"
    )]
    pub aspect_ratio: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "durationSeconds"
    )]
    pub duration_seconds: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "personGeneration"
    )]
    pub person_generation: Option<String>,
}

/// Google Veo video generation request (`models/{model}:generateVideos`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiVideoGenerationRequest {
    pub instances: Vec<GeminiVideoInstance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<GeminiVideoParameters>,
}

/// Generated video sample returned by a finished Veo operation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiVideoSample {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<GeminiVideoAsset>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "gcsUri")]
    pub gcs_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiVideoAsset {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiVideoOperationResponse {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "generateVideoResponse"
    )]
    pub generate_video_response: Option<GeminiVideoGenerateResponse>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiVideoGenerateResponse {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "generatedSamples"
    )]
    pub generated_samples: Option<Vec<GeminiVideoSample>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub videos: Option<Vec<GeminiVideoSample>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "raiMediaFilteredReasons"
    )]
    pub rai_media_filtered_reasons: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiVideoOperationError {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Google Veo long-running operation envelope (`name`/`done`/`response`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiVideoOperation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<GeminiVideoOperationResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<GeminiVideoOperationError>,
}

impl GeminiVideoOperation {
    /// Operation resource name, usable as the polling identifier.
    pub fn operation_name(&self) -> Option<&str> {
        self.name
            .as_deref()
            .filter(|value| !value.trim().is_empty())
    }

    /// Video URIs from a finished operation, if any.
    pub fn video_uris(&self) -> Vec<String> {
        let Some(response) = self.response.as_ref() else {
            return Vec::new();
        };
        let Some(generate_video_response) = response.generate_video_response.as_ref() else {
            return Vec::new();
        };
        let samples = generate_video_response
            .generated_samples
            .as_ref()
            .or(generate_video_response.videos.as_ref());
        samples
            .into_iter()
            .flatten()
            .filter_map(|sample| {
                sample
                    .video
                    .as_ref()
                    .and_then(|video| video.uri.clone().or_else(|| video.url.clone()))
                    .or_else(|| sample.uri.clone())
                    .or_else(|| sample.url.clone())
                    .or_else(|| sample.gcs_uri.clone())
            })
            .filter(|uri| !uri.trim().is_empty())
            .collect()
    }

    /// Safety-filter failure message when the operation finished without media.
    pub fn filtered_reason(&self) -> Option<String> {
        self.response
            .as_ref()
            .and_then(|response| response.generate_video_response.as_ref())
            .and_then(|generate_video_response| {
                generate_video_response.rai_media_filtered_reasons.as_ref()
            })
            .and_then(|reasons| reasons.first().cloned())
    }
}

/// One Gemini image generation instance (`:generateImages` envelope).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiImageGenerationInstance {
    pub prompt: String,
    /// Optional reference image. The Gemini API expects base64-encoded bytes
    /// (`image.bytesBase64Encoded`); the generations command plane carries
    /// image URLs only, so image-conditioned instances are rejected upstream
    /// of this envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<serde_json::Value>,
}

/// Tuning parameters for a Gemini image generation request.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiImageGenerationParameters {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "sampleCount"
    )]
    pub sample_count: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "aspectRatio"
    )]
    pub aspect_ratio: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "personGeneration"
    )]
    pub person_generation: Option<String>,
}

/// Gemini image generation request (`models/{model}:generateImages`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiImageGenerationRequest {
    pub instances: Vec<GeminiImageGenerationInstance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<GeminiImageGenerationParameters>,
}

/// One generated image prediction returned by a finished image generation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiImagePrediction {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "bytesBase64Encoded"
    )]
    pub bytes_base64_encoded: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "mimeType")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "gcsUri")]
    pub gcs_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Gemini image generation response (`predictions` envelope).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeminiImageGenerationResponse {
    #[serde(default)]
    pub predictions: Vec<GeminiImagePrediction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ProviderTaskError>,
}

impl GeminiImageGenerationResponse {
    /// Image locators from a finished generation, preferring hosted URLs over
    /// inline bytes; inline predictions become `data:` URLs so the stored
    /// result stays self-contained.
    pub fn image_locators(&self) -> Vec<(String, Option<String>)> {
        self.predictions
            .iter()
            .filter_map(|prediction| {
                if let Some(url) = prediction
                    .url
                    .clone()
                    .or_else(|| prediction.uri.clone())
                    .or_else(|| prediction.gcs_uri.clone())
                    .filter(|value| !value.trim().is_empty())
                {
                    return Some((url, prediction.mime_type.clone()));
                }
                let bytes = prediction.bytes_base64_encoded.as_deref()?;
                if bytes.trim().is_empty() {
                    return None;
                }
                let mime_type = prediction
                    .mime_type
                    .clone()
                    .unwrap_or_else(|| "image/png".to_string());
                Some((format!("data:{mime_type};base64,{bytes}"), Some(mime_type)))
            })
            .collect()
    }
}

/// Percent-encodes a single path segment, preserving the unreserved set so
/// gateway model ids travel without ambiguation.
fn encode_path_segment(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.trim().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(*byte as char)
            }
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    encoded
}

/// Canonical provider image task envelope returned by the gateway for
/// task-based image vendors (Kling). Mirrors the nano-banana task schema.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderImageGenerationTask {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Vendor-reported model for the finished task; the refresh path uses it
    /// as the metering model because the original command is not reloaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<ProviderGeneratedMedia>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ProviderTaskError>,
}

/// Kling sound-effect task envelope (`/v1/audio/text-to-audio` create and
/// query).
///
/// Kling answers `{ code, message, request_id, data: { task_id, task_status,
/// task_status_msg, task_result: { audios: [{ id, url }] } } }`. The generated
/// SDK model for this endpoint types `data` as a flat string map, which cannot
/// carry the nested `task_result` the vendor actually returns; this envelope is
/// owned here and issued through the SDK's authenticated HTTP transport, the
/// same route already used for the Volcengine image and Gemini video surfaces.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KlingAudioTaskEnvelope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<KlingAudioTaskData>,
}

/// Kling sound-effect task record.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KlingAudioTaskData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_status_msg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_result: Option<KlingAudioTaskResult>,
}

/// Kling sound-effect task output.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KlingAudioTaskResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audios: Option<Vec<KlingAudioResultItem>>,
}

/// One rendered Kling sound effect.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KlingAudioResultItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_url: Option<String>,
}

/// Alibaba DashScope speech synthesis response.
///
/// The generated SDK model types `output` and `usage` as flat string maps,
/// while the vendor returns nested objects (`output.audio.url`,
/// `output.finish_reason`, numeric usage counters). Those envelopes are owned
/// here and read through the SDK's authenticated HTTP transport.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AlibabaSpeechEnvelope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<serde_json::Value>,
}

/// Unwraps the contract's Kling image task envelope into the provider's
/// canonical task shape.
///
/// The Kling image create/query endpoints answer
/// `{ code, message, request_id, data: { task_id, task_status, task_result:
/// { images: [{ url }] } } }` — unlike Kling's video endpoints, which answer a
/// flat task record. The adapter polls `data.task_status` and reads result URLs
/// from `data.task_result.images`, so reading the wrapper as a flat task loses
/// both and fails the command.
fn provider_image_task_from_kling(task: KlingImageGenerationTask) -> ProviderImageGenerationTask {
    let data = task.data.unwrap_or_default();
    let images = data
        .task_result
        .and_then(|result| result.images)
        .map(|items| {
            items
                .into_iter()
                .filter_map(|item| {
                    let url = item.url.filter(|value| !value.trim().is_empty())?;
                    Some(ProviderGeneratedMedia {
                        url: Some(url),
                        ..ProviderGeneratedMedia::default()
                    })
                })
                .collect::<Vec<_>>()
        });
    let failed = data
        .task_status
        .as_deref()
        .is_some_and(|status| status.eq_ignore_ascii_case("failed"))
        || task.code.is_some_and(|code| code != 0);
    let error = failed.then(|| ProviderTaskError {
        code: task.code.map(|code| code.to_string()),
        message: data.task_status_msg.or(task.message),
        r#type: None,
    });
    ProviderImageGenerationTask {
        task_id: data.task_id,
        status: data.task_status,
        images,
        error,
        ..ProviderImageGenerationTask::default()
    }
}

/// Volcengine Ark image generation request (OpenAI-compatible shape).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VolcengineImageGenerationRequest {
    pub model: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequential_image_generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequential_image_generation_options: Option<std::collections::HashMap<String, i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watermark: Option<bool>,
}

/// Volcengine Ark image generation response (OpenAI-compatible shape).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VolcengineImageGenerationResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Vec<VolcengineImageData>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<VolcengineImageUsage>,
}

/// One generated image in a Volcengine Ark response.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VolcengineImageData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Base64 image payload returned when the caller requested
    /// `response_format = "b64_json"`; official Ark image responses use
    /// `b64_json` instead of `url` in that mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b64_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
}

/// Volcengine Ark image usage block.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VolcengineImageUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_images: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<i64>,
}

/// Test seam capturing the last request and returning a scripted response.
pub mod test_support {
    use async_trait::async_trait;
    use std::sync::Mutex;

    use super::*;

    /// Scripted gateway: overrides only the vendor calls a test exercises.
    pub struct ScriptedGateway {
        pub openai_image_generation: Mutex<Option<OpenAiImageList>>,
        pub last_openai_image_request: Mutex<Option<OpenAiImageGenerationRequest>>,
        pub minimax_image_generation: Mutex<Option<MinimaxImageGenerationResponse>>,
        pub last_minimax_image_request: Mutex<Option<MinimaxImageGenerationRequest>>,
        pub elevenlabs_sound_generation: Mutex<Option<ElevenLabsSoundGenerationResponse>>,
        pub last_elevenlabs_sound_request: Mutex<Option<ElevenLabsSoundGenerationRequest>>,
        pub kling_audio_create_task: Mutex<Option<KlingAudioTaskEnvelope>>,
        pub last_kling_audio_create_request: Mutex<Option<KlingSoundGenerationRequest>>,
        pub kling_audio_retrieve_task: Mutex<Option<KlingAudioTaskEnvelope>>,
        pub last_kling_audio_retrieve_task_id: Mutex<Option<String>>,
        pub vidu_audio_task: Mutex<Option<ViduAudioGenerationTask>>,
        pub last_vidu_audio_request: Mutex<Option<ViduTextToAudioRequest>>,
        pub stability_audio_bytes: Mutex<Option<Vec<u8>>>,
        pub last_stability_audio_request: Mutex<Option<StabilityAudioRequest>>,
        pub elevenlabs_text_to_speech: Mutex<Option<ElevenLabsTextToSpeechResponse>>,
        pub last_elevenlabs_text_to_speech:
            Mutex<Option<(String, ElevenLabsTextToSpeechRequest, Option<String>)>>,
        pub volcengine_speech: Mutex<Option<Vec<u8>>>,
        pub last_volcengine_speech_request: Mutex<Option<OpenAiSpeechCreateRequest>>,
        pub openai_speech: Mutex<Option<Vec<u8>>>,
        pub last_openai_speech_request: Mutex<Option<OpenAiSpeechCreateRequest>>,
        pub openai_transcription: Mutex<Option<OpenAiAudioTranscription>>,
        pub last_openai_transcription_request: Mutex<Option<OpenAiAudioTranscriptionRequest>>,
        pub openai_translation: Mutex<Option<OpenAiAudioTranslation>>,
        pub last_openai_translation_request: Mutex<Option<OpenAiAudioTranslationRequest>>,
        pub minimax_speech: Mutex<Option<MinimaxTextToSpeechResponse>>,
        pub last_minimax_speech_request: Mutex<Option<MinimaxTextToSpeechRequest>>,
        pub minimax_music_generation: Mutex<Option<MiniMaxMusicGenerationResponse>>,
        pub last_minimax_music_request: Mutex<Option<MiniMaxMusicGenerationRequest>>,
        pub suno_create_task: Mutex<Option<SunoMusicGenerationResponse>>,
        pub last_suno_create_request: Mutex<Option<SunoMusicGenerationRequest>>,
        pub suno_retrieve_task: Mutex<Option<SunoMusicGenerationTaskResponse>>,
        pub elevenlabs_music_bytes: Mutex<Option<Vec<u8>>>,
        pub last_elevenlabs_music_request:
            Mutex<Option<(ElevenLabsMusicGenerationRequest, Option<String>)>>,
        pub mureka_create_task: Mutex<Option<MurekaMusicGenerationTask>>,
        pub mureka_retrieve_task: Mutex<Option<MurekaMusicGenerationTask>>,
        pub last_mureka_music_request: Mutex<Option<MurekaMusicGenerationRequest>>,
        pub kling_avatar_create_task: Mutex<Option<KlingVideoGenerationTask>>,
        pub last_kling_avatar_request: Mutex<Option<KlingAvatarCreateRequest>>,
        pub kling_motion_control_create_task: Mutex<Option<KlingVideoGenerationTask>>,
        pub last_kling_motion_control_request: Mutex<Option<KlingMotionControlRequest>>,
        pub vidu_template_create_task: Mutex<Option<ViduTemplateTask>>,
        pub last_vidu_template_request: Mutex<Option<ViduTemplateRequest>>,
        pub gemini_video_operation: Mutex<Option<GeminiVideoOperation>>,
        pub last_gemini_video_request: Mutex<Option<(String, GeminiVideoGenerationRequest)>>,
        pub last_gemini_video_operation_name: Mutex<Option<String>>,
        pub gemini_image_generation: Mutex<Option<GeminiImageGenerationResponse>>,
        pub last_gemini_image_request: Mutex<Option<(String, GeminiImageGenerationRequest)>>,
        pub kling_video_create_task: Mutex<Option<KlingVideoGenerationTask>>,
        pub last_kling_video_create_request: Mutex<Option<KlingVideoGenerationRequest>>,
        pub kling_video_retrieve_task: Mutex<Option<KlingVideoGenerationTask>>,
        pub openai_video_create: Mutex<Option<OpenAiVideo>>,
        pub openai_video_retrieve: Mutex<Option<OpenAiVideo>>,
        pub last_openai_video_extend_request: Mutex<Option<OpenAiVideoExtendRequest>>,
        pub openai_image_edit_list: Mutex<Option<OpenAiImageList>>,
        pub last_openai_image_edit_request: Mutex<Option<OpenAiImageEditRequest>>,
        pub kling_image_create_task: Mutex<Option<ProviderImageGenerationTask>>,
        pub last_kling_image_request: Mutex<Option<KlingImageGenerationRequest>>,
        pub kling_image_retrieve_task: Mutex<Option<ProviderImageGenerationTask>>,
        pub last_kling_image_retrieve_task_id: Mutex<Option<String>>,
        pub vidu_image_task: Mutex<Option<ViduImageGenerationTask>>,
        pub last_vidu_image_request: Mutex<Option<ViduReferenceToImageRequest>>,
        pub vidu_image_creations: Mutex<Option<ViduTaskCreationsResponse>>,
        pub last_vidu_image_retrieve_task_id: Mutex<Option<String>>,
        /// Last Sora video create request.
        pub last_openai_video_request: Mutex<Option<OpenAiVideoCreateRequest>>,
        /// One scripted task response for every Vidu video create surface.
        pub vidu_video_task: Mutex<Option<ViduVideoGenerationTask>>,
        /// One scripted query response for every Vidu video retrieve surface.
        pub vidu_video_creations: Mutex<Option<ViduTaskCreationsResponse>>,
        pub last_vidu_video_retrieve_task_id: Mutex<Option<String>>,
        /// Last Vidu video create call: surface name plus serialized body.
        pub last_vidu_video_request: Mutex<Option<(String, serde_json::Value)>>,
        pub volcengine_image_response: Mutex<Option<VolcengineImageGenerationResponse>>,
        pub last_volcengine_image_request: Mutex<Option<VolcengineImageGenerationRequest>>,
        pub volcengine_video_task: Mutex<Option<VolcengineContentGenerationTaskCreateResponse>>,
        pub volcengine_video_retrieve_task: Mutex<Option<VolcengineContentGenerationTask>>,
        pub last_volcengine_video_retrieve_task_id: Mutex<Option<String>>,
        pub last_volcengine_video_request: Mutex<Option<serde_json::Value>>,
        pub audio_voice_list: Mutex<Option<OpenAiVoiceList>>,
        pub alibaba_image_response: Mutex<Option<AlibabaImageGenerationResponse>>,
        pub last_alibaba_image_request: Mutex<Option<AlibabaImageGenerationRequest>>,
        pub alibaba_task: Mutex<Option<AlibabaVideoGenerationTask>>,
        pub alibaba_video_response: Mutex<Option<AlibabaVideoGenerationResponse>>,
        pub last_alibaba_video_request: Mutex<Option<AlibabaVideoGenerationRequest>>,
        pub last_alibaba_retrieve_task_id: Mutex<Option<String>>,
        pub black_forest_labs_image_task: Mutex<Option<BlackForestLabsImageGenerationTask>>,
        pub black_forest_labs_video_task: Mutex<Option<BlackForestLabsVideoGenerationTask>>,
        pub last_black_forest_labs_result_id: Mutex<Option<String>>,
        pub runway_task_accepted: Mutex<Option<RunwayTaskAccepted>>,
        pub runway_task: Mutex<Option<RunwayTask>>,
        pub last_runway_text_to_image_request: Mutex<Option<RunwayTextToImageRequest>>,
        pub stability_image_response: Mutex<Option<StabilityImageGenerationResponse>>,
        pub last_stability_image_request: Mutex<Option<(String, StabilityImageGenerationRequest)>>,
        pub xai_image_response: Mutex<Option<XaiImageGenerationResponse>>,
        pub xai_image_task: Mutex<Option<XaiDeferredImageResponse>>,
        pub zhipu_image_response: Mutex<Option<ZhipuImageGenerationResponse>>,
        pub luma_task: Mutex<Option<LumaVideoGenerationTask>>,
        pub minimax_video_task: Mutex<Option<MinimaxVideoGenerationTask>>,
        pub last_minimax_video_request: Mutex<Option<MinimaxVideoGenerationRequest>>,
        pub minimax_file: Mutex<Option<MinimaxFileRetrieveResponse>>,
        pub pixverse_response: Mutex<Option<PixverseVideoGenerationResponse>>,
        pub pixverse_task: Mutex<Option<PixverseVideoGenerationTask>>,
        pub xai_video_start: Mutex<Option<XaiVideoStartResponse>>,
        pub xai_video_task: Mutex<Option<XaiVideoGenerationTask>>,
        pub last_xai_video_request: Mutex<Option<serde_json::Value>>,
        pub zhipu_video_task: Mutex<Option<ZhipuVideoGenerationTask>>,
        pub last_zhipu_video_request: Mutex<Option<ZhipuVideoGenerationRequest>>,
        pub alibaba_speech_response: Mutex<Option<AlibabaSpeechEnvelope>>,
        pub last_alibaba_speech_request: Mutex<Option<AlibabaSpeechRequest>>,
        pub bytedance_speech_bytes: Mutex<Option<Vec<u8>>>,
        pub last_bytedance_speech_request: Mutex<Option<BytedanceSpeechRequest>>,
        pub bytedance_image_response: Mutex<Option<BytedanceImageGenerationResponse>>,
        pub last_bytedance_image_request: Mutex<Option<BytedanceImageGenerationRequest>>,
        pub bytedance_video_task: Mutex<Option<BytedanceVideoGenerationTask>>,
        pub bytedance_video_retrieve_task: Mutex<Option<BytedanceVideoGenerationTask>>,
        pub last_bytedance_video_request: Mutex<Option<serde_json::Value>>,
        pub last_bytedance_video_retrieve_task_id: Mutex<Option<String>>,
    }

    impl Default for ScriptedGateway {
        fn default() -> Self {
            Self {
                openai_image_generation: Mutex::new(None),
                last_openai_image_request: Mutex::new(None),
                minimax_image_generation: Mutex::new(None),
                last_minimax_image_request: Mutex::new(None),
                elevenlabs_sound_generation: Mutex::new(None),
                last_elevenlabs_sound_request: Mutex::new(None),
                elevenlabs_text_to_speech: Mutex::new(None),
                last_elevenlabs_text_to_speech: Mutex::new(None),
                volcengine_speech: Mutex::new(None),
                last_volcengine_speech_request: Mutex::new(None),
                openai_speech: Mutex::new(None),
                last_openai_speech_request: Mutex::new(None),
                openai_transcription: Mutex::new(None),
                last_openai_transcription_request: Mutex::new(None),
                openai_translation: Mutex::new(None),
                last_openai_translation_request: Mutex::new(None),
                minimax_speech: Mutex::new(None),
                last_minimax_speech_request: Mutex::new(None),
                minimax_music_generation: Mutex::new(None),
                last_minimax_music_request: Mutex::new(None),
                suno_create_task: Mutex::new(None),
                last_suno_create_request: Mutex::new(None),
                suno_retrieve_task: Mutex::new(None),
                elevenlabs_music_bytes: Mutex::new(None),
                last_elevenlabs_music_request: Mutex::new(None),
                mureka_create_task: Mutex::new(None),
                mureka_retrieve_task: Mutex::new(None),
                last_mureka_music_request: Mutex::new(None),
                kling_avatar_create_task: Mutex::new(None),
                last_kling_avatar_request: Mutex::new(None),
                kling_motion_control_create_task: Mutex::new(None),
                last_kling_motion_control_request: Mutex::new(None),
                vidu_template_create_task: Mutex::new(None),
                last_vidu_template_request: Mutex::new(None),
                gemini_video_operation: Mutex::new(None),
                last_gemini_video_request: Mutex::new(None),
                last_gemini_video_operation_name: Mutex::new(None),
                gemini_image_generation: Mutex::new(None),
                last_gemini_image_request: Mutex::new(None),
                kling_video_create_task: Mutex::new(None),
                last_kling_video_create_request: Mutex::new(None),
                kling_video_retrieve_task: Mutex::new(None),
                openai_video_create: Mutex::new(None),
                openai_video_retrieve: Mutex::new(None),
                last_openai_video_extend_request: Mutex::new(None),
                openai_image_edit_list: Mutex::new(None),
                last_openai_image_edit_request: Mutex::new(None),
                kling_image_create_task: Mutex::new(None),
                last_kling_image_request: Mutex::new(None),
                kling_image_retrieve_task: Mutex::new(None),
                last_kling_image_retrieve_task_id: Mutex::new(None),
                vidu_image_task: Mutex::new(None),
                last_vidu_image_request: Mutex::new(None),
                vidu_video_task: Mutex::new(None),
                last_vidu_video_request: Mutex::new(None),
                last_openai_video_request: Mutex::new(None),
                vidu_image_creations: Mutex::new(None),
                last_vidu_image_retrieve_task_id: Mutex::new(None),
                vidu_video_creations: Mutex::new(None),
                last_vidu_video_retrieve_task_id: Mutex::new(None),
                volcengine_image_response: Mutex::new(None),
                last_volcengine_image_request: Mutex::new(None),
                volcengine_video_task: Mutex::new(None),
                volcengine_video_retrieve_task: Mutex::new(None),
                last_volcengine_video_retrieve_task_id: Mutex::new(None),
                last_volcengine_video_request: Mutex::new(None),
                audio_voice_list: Mutex::new(None),
                kling_audio_create_task: Mutex::new(None),
                last_kling_audio_create_request: Mutex::new(None),
                kling_audio_retrieve_task: Mutex::new(None),
                last_kling_audio_retrieve_task_id: Mutex::new(None),
                vidu_audio_task: Mutex::new(None),
                last_vidu_audio_request: Mutex::new(None),
                stability_audio_bytes: Mutex::new(None),
                last_stability_audio_request: Mutex::new(None),
                alibaba_image_response: Mutex::new(None),
                last_alibaba_image_request: Mutex::new(None),
                alibaba_task: Mutex::new(None),
                alibaba_video_response: Mutex::new(None),
                last_alibaba_video_request: Mutex::new(None),
                last_alibaba_retrieve_task_id: Mutex::new(None),
                black_forest_labs_image_task: Mutex::new(None),
                black_forest_labs_video_task: Mutex::new(None),
                last_black_forest_labs_result_id: Mutex::new(None),
                runway_task_accepted: Mutex::new(None),
                runway_task: Mutex::new(None),
                last_runway_text_to_image_request: Mutex::new(None),
                stability_image_response: Mutex::new(None),
                last_stability_image_request: Mutex::new(None),
                xai_image_response: Mutex::new(None),
                xai_image_task: Mutex::new(None),
                zhipu_image_response: Mutex::new(None),
                luma_task: Mutex::new(None),
                minimax_video_task: Mutex::new(None),
                last_minimax_video_request: Mutex::new(None),
                minimax_file: Mutex::new(None),
                pixverse_response: Mutex::new(None),
                pixverse_task: Mutex::new(None),
                xai_video_start: Mutex::new(None),
                xai_video_task: Mutex::new(None),
                last_xai_video_request: Mutex::new(None),
                zhipu_video_task: Mutex::new(None),
                last_zhipu_video_request: Mutex::new(None),
                alibaba_speech_response: Mutex::new(None),
                last_alibaba_speech_request: Mutex::new(None),
                bytedance_speech_bytes: Mutex::new(None),
                last_bytedance_speech_request: Mutex::new(None),
                bytedance_image_response: Mutex::new(None),
                last_bytedance_image_request: Mutex::new(None),
                bytedance_video_task: Mutex::new(None),
                bytedance_video_retrieve_task: Mutex::new(None),
                last_bytedance_video_request: Mutex::new(None),
                last_bytedance_video_retrieve_task_id: Mutex::new(None),
            }
        }
    }

    #[async_trait]
    impl MediaSdkGateway for ScriptedGateway {
        /// Test doubles do not carry credentials: an identity-bound dispatch
        /// gets a fresh, unscripted double. Tests that need to observe caller
        /// binding implement their own recording gateway.
        fn with_caller(&self, _caller: &CallerCredentials) -> Arc<dyn MediaSdkGateway> {
            Arc::new(ScriptedGateway::default())
        }

        async fn list_audio_voices(&self) -> Result<OpenAiVoiceList, SdkworkError> {
            self.audio_voice_list
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted audio voice list response".to_string(),
                })
        }

        async fn openai_create_image_generation(
            &self,
            body: &OpenAiImageGenerationRequest,
        ) -> Result<OpenAiImageList, SdkworkError> {
            *self.last_openai_image_request.lock().unwrap() = Some(body.clone());
            self.openai_image_generation
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted openai image generation response".to_string(),
                })
        }

        async fn elevenlabs_create_sound_generation(
            &self,
            body: &ElevenLabsSoundGenerationRequest,
            _output_format: Option<&str>,
        ) -> Result<ElevenLabsSoundGenerationResponse, SdkworkError> {
            *self.last_elevenlabs_sound_request.lock().unwrap() = Some(body.clone());
            self.elevenlabs_sound_generation
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted elevenlabs sound generation response".to_string(),
                })
        }

        async fn kling_create_text_to_audio(
            &self,
            body: &KlingSoundGenerationRequest,
        ) -> Result<KlingAudioTaskEnvelope, SdkworkError> {
            *self.last_kling_audio_create_request.lock().unwrap() = Some(body.clone());
            self.kling_audio_create_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted kling audio create response".to_string(),
                })
        }

        async fn kling_retrieve_text_to_audio(
            &self,
            task_id: &str,
        ) -> Result<KlingAudioTaskEnvelope, SdkworkError> {
            *self.last_kling_audio_retrieve_task_id.lock().unwrap() = Some(task_id.to_string());
            self.kling_audio_retrieve_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted kling audio retrieve response".to_string(),
                })
        }

        async fn vidu_create_text_to_audio(
            &self,
            body: &ViduTextToAudioRequest,
        ) -> Result<ViduAudioGenerationTask, SdkworkError> {
            *self.last_vidu_audio_request.lock().unwrap() = Some(body.clone());
            self.vidu_audio_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted vidu audio response".to_string(),
                })
        }

        async fn vidu_retrieve_audio_creations(
            &self,
            _task_id: &str,
        ) -> Result<ViduTaskCreationsResponse, SdkworkError> {
            self.vidu_video_creations
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted vidu audio creations response".to_string(),
                })
        }

        async fn stability_create_audio(
            &self,
            body: &StabilityAudioRequest,
        ) -> Result<Vec<u8>, SdkworkError> {
            *self.last_stability_audio_request.lock().unwrap() = Some(body.clone());
            self.stability_audio_bytes
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted stability audio response".to_string(),
                })
        }

        async fn elevenlabs_create_text_to_speech(
            &self,
            voice_id: &str,
            body: &ElevenLabsTextToSpeechRequest,
            output_format: Option<&str>,
        ) -> Result<ElevenLabsTextToSpeechResponse, SdkworkError> {
            *self.last_elevenlabs_text_to_speech.lock().unwrap() = Some((
                voice_id.to_string(),
                body.clone(),
                output_format.map(str::to_string),
            ));
            self.elevenlabs_text_to_speech
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted elevenlabs text to speech response".to_string(),
                })
        }

        async fn volcengine_create_speech(
            &self,
            body: &OpenAiSpeechCreateRequest,
        ) -> Result<Vec<u8>, SdkworkError> {
            *self.last_volcengine_speech_request.lock().unwrap() = Some(body.clone());
            self.volcengine_speech
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted volcengine speech response".to_string(),
                })
        }

        async fn openai_create_speech(
            &self,
            body: &OpenAiSpeechCreateRequest,
        ) -> Result<Vec<u8>, SdkworkError> {
            *self.last_openai_speech_request.lock().unwrap() = Some(body.clone());
            self.openai_speech
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted openai speech response".to_string(),
                })
        }

        async fn minimax_create_text_to_speech(
            &self,
            body: &MinimaxTextToSpeechRequest,
        ) -> Result<MinimaxTextToSpeechResponse, SdkworkError> {
            *self.last_minimax_speech_request.lock().unwrap() = Some(body.clone());
            self.minimax_speech
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted minimax speech response".to_string(),
                })
        }

        async fn openai_create_transcription(
            &self,
            body: &OpenAiAudioTranscriptionRequest,
        ) -> Result<OpenAiAudioTranscription, SdkworkError> {
            *self.last_openai_transcription_request.lock().unwrap() = Some(body.clone());
            self.openai_transcription
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted openai transcription response".to_string(),
                })
        }

        async fn openai_create_translation(
            &self,
            body: &OpenAiAudioTranslationRequest,
        ) -> Result<OpenAiAudioTranslation, SdkworkError> {
            *self.last_openai_translation_request.lock().unwrap() = Some(body.clone());
            self.openai_translation
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted openai translation response".to_string(),
                })
        }

        async fn minimax_create_music_generation(
            &self,
            body: &MiniMaxMusicGenerationRequest,
        ) -> Result<MiniMaxMusicGenerationResponse, SdkworkError> {
            *self.last_minimax_music_request.lock().unwrap() = Some(body.clone());
            self.minimax_music_generation
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted minimax music generation response".to_string(),
                })
        }

        async fn suno_create_music_generation(
            &self,
            body: &SunoMusicGenerationRequest,
        ) -> Result<SunoMusicGenerationResponse, SdkworkError> {
            *self.last_suno_create_request.lock().unwrap() = Some(body.clone());
            self.suno_create_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted suno music generation response".to_string(),
                })
        }

        async fn suno_retrieve_music_generation(
            &self,
            _task_id: &str,
        ) -> Result<SunoMusicGenerationTaskResponse, SdkworkError> {
            self.suno_retrieve_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted suno music task response".to_string(),
                })
        }

        async fn elevenlabs_create_music_generation(
            &self,
            body: &ElevenLabsMusicGenerationRequest,
            output_format: Option<&str>,
        ) -> Result<Vec<u8>, SdkworkError> {
            *self.last_elevenlabs_music_request.lock().unwrap() =
                Some((body.clone(), output_format.map(str::to_owned)));
            self.elevenlabs_music_bytes
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted elevenlabs music bytes".to_string(),
                })
        }

        async fn mureka_create_music_generation(
            &self,
            body: &MurekaMusicGenerationRequest,
        ) -> Result<MurekaMusicGenerationTask, SdkworkError> {
            *self.last_mureka_music_request.lock().unwrap() = Some(body.clone());
            self.mureka_create_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted mureka create response".to_string(),
                })
        }

        async fn mureka_retrieve_music_generation(
            &self,
            _task_id: &str,
        ) -> Result<MurekaMusicGenerationTask, SdkworkError> {
            self.mureka_retrieve_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted mureka retrieve response".to_string(),
                })
        }

        async fn kling_create_avatar(
            &self,
            body: &KlingAvatarCreateRequest,
        ) -> Result<KlingVideoGenerationTask, SdkworkError> {
            *self.last_kling_avatar_request.lock().unwrap() = Some(body.clone());
            self.kling_avatar_create_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted kling avatar task response".to_string(),
                })
        }

        async fn kling_create_motion_control(
            &self,
            body: &KlingMotionControlRequest,
        ) -> Result<KlingVideoGenerationTask, SdkworkError> {
            *self.last_kling_motion_control_request.lock().unwrap() = Some(body.clone());
            self.kling_motion_control_create_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted kling motion control task response".to_string(),
                })
        }

        async fn vidu_create_template(
            &self,
            body: &ViduTemplateRequest,
        ) -> Result<ViduTemplateTask, SdkworkError> {
            *self.last_vidu_template_request.lock().unwrap() = Some(body.clone());
            self.vidu_template_create_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted vidu template task response".to_string(),
                })
        }

        async fn vidu_retrieve_video_creations(
            &self,
            task_id: &str,
        ) -> Result<ViduTaskCreationsResponse, SdkworkError> {
            *self.last_vidu_video_retrieve_task_id.lock().unwrap() = Some(task_id.to_string());
            self.vidu_video_creations
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted vidu video retrieve response".to_string(),
                })
        }

        async fn gemini_create_video_generation(
            &self,
            model: &str,
            body: &GeminiVideoGenerationRequest,
        ) -> Result<GeminiVideoOperation, SdkworkError> {
            *self.last_gemini_video_request.lock().unwrap() =
                Some((model.to_string(), body.clone()));
            self.gemini_video_operation
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted gemini video operation response".to_string(),
                })
        }

        async fn gemini_retrieve_video_operation(
            &self,
            operation_name: &str,
        ) -> Result<GeminiVideoOperation, SdkworkError> {
            *self.last_gemini_video_operation_name.lock().unwrap() =
                Some(operation_name.to_string());
            self.gemini_video_operation
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted gemini video operation response".to_string(),
                })
        }

        async fn gemini_create_image_generation(
            &self,
            model: &str,
            body: &GeminiImageGenerationRequest,
        ) -> Result<GeminiImageGenerationResponse, SdkworkError> {
            *self.last_gemini_image_request.lock().unwrap() =
                Some((model.to_string(), body.clone()));
            self.gemini_image_generation
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted gemini image generation response".to_string(),
                })
        }

        async fn minimax_create_image_generation(
            &self,
            body: &MinimaxImageGenerationRequest,
        ) -> Result<MinimaxImageGenerationResponse, SdkworkError> {
            *self.last_minimax_image_request.lock().unwrap() = Some(body.clone());
            self.minimax_image_generation
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted minimax image response".to_string(),
                })
        }

        async fn kling_create_video_generation(
            &self,
            body: &KlingVideoGenerationRequest,
        ) -> Result<KlingVideoGenerationTask, SdkworkError> {
            *self.last_kling_video_create_request.lock().unwrap() = Some(body.clone());
            self.kling_video_create_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted kling video create response".to_string(),
                })
        }

        async fn kling_retrieve_video_generation(
            &self,
            _task_id: &str,
        ) -> Result<KlingVideoGenerationTask, SdkworkError> {
            self.kling_video_retrieve_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted kling video retrieve response".to_string(),
                })
        }

        async fn openai_create_video(
            &self,
            body: &OpenAiVideoCreateRequest,
        ) -> Result<OpenAiVideo, SdkworkError> {
            *self.last_openai_video_request.lock().unwrap() = Some(body.clone());
            self.openai_video_create
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted openai video create response".to_string(),
                })
        }

        async fn openai_create_video_extension(
            &self,
            body: &OpenAiVideoExtendRequest,
        ) -> Result<OpenAiVideo, SdkworkError> {
            *self.last_openai_video_extend_request.lock().unwrap() = Some(body.clone());
            self.openai_video_create
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted openai video extend response".to_string(),
                })
        }

        async fn openai_retrieve_video(
            &self,
            _video_id: &str,
        ) -> Result<OpenAiVideo, SdkworkError> {
            self.openai_video_retrieve
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted openai video retrieve response".to_string(),
                })
        }

        async fn openai_create_image_edit(
            &self,
            body: &OpenAiImageEditRequest,
        ) -> Result<OpenAiImageList, SdkworkError> {
            *self.last_openai_image_edit_request.lock().unwrap() = Some(body.clone());
            self.openai_image_edit_list
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted openai image edit response".to_string(),
                })
        }

        async fn kling_create_image_generation(
            &self,
            body: &KlingImageGenerationRequest,
        ) -> Result<ProviderImageGenerationTask, SdkworkError> {
            *self.last_kling_image_request.lock().unwrap() = Some(body.clone());
            self.kling_image_create_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted kling image create response".to_string(),
                })
        }

        async fn kling_retrieve_image_generation(
            &self,
            task_id: &str,
        ) -> Result<ProviderImageGenerationTask, SdkworkError> {
            *self.last_kling_image_retrieve_task_id.lock().unwrap() = Some(task_id.to_string());
            self.kling_image_retrieve_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted kling image retrieve response".to_string(),
                })
        }

        async fn vidu_create_reference_to_image(
            &self,
            body: &ViduReferenceToImageRequest,
        ) -> Result<ViduImageGenerationTask, SdkworkError> {
            *self.last_vidu_image_request.lock().unwrap() = Some(body.clone());
            self.vidu_image_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted vidu image create response".to_string(),
                })
        }

        async fn vidu_retrieve_image_creations(
            &self,
            task_id: &str,
        ) -> Result<ViduTaskCreationsResponse, SdkworkError> {
            *self.last_vidu_image_retrieve_task_id.lock().unwrap() = Some(task_id.to_string());
            self.vidu_image_creations
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted vidu image creations response".to_string(),
                })
        }

        async fn vidu_create_text_to_video(
            &self,
            body: &ViduTextToVideoRequest,
        ) -> Result<ViduVideoGenerationTask, SdkworkError> {
            *self.last_vidu_video_request.lock().unwrap() = Some((
                "text2video".to_string(),
                serde_json::to_value(body).unwrap_or_default(),
            ));
            self.vidu_video_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted vidu video create response".to_string(),
                })
        }

        async fn vidu_create_image_to_video(
            &self,
            body: &ViduImageToVideoRequest,
        ) -> Result<ViduVideoGenerationTask, SdkworkError> {
            *self.last_vidu_video_request.lock().unwrap() = Some((
                "img2video".to_string(),
                serde_json::to_value(body).unwrap_or_default(),
            ));
            self.vidu_video_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted vidu video create response".to_string(),
                })
        }

        async fn vidu_create_reference_to_video(
            &self,
            body: &ViduReferenceToVideoRequest,
        ) -> Result<ViduVideoGenerationTask, SdkworkError> {
            *self.last_vidu_video_request.lock().unwrap() = Some((
                "reference2video".to_string(),
                serde_json::to_value(body).unwrap_or_default(),
            ));
            self.vidu_video_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted vidu video create response".to_string(),
                })
        }

        async fn vidu_create_start_end_to_video(
            &self,
            body: &ViduStartEndToVideoRequest,
        ) -> Result<ViduVideoGenerationTask, SdkworkError> {
            *self.last_vidu_video_request.lock().unwrap() = Some((
                "start_end2video".to_string(),
                serde_json::to_value(body).unwrap_or_default(),
            ));
            self.vidu_video_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted vidu video create response".to_string(),
                })
        }

        async fn volcengine_create_image_generation(
            &self,
            body: &VolcengineImageGenerationRequest,
        ) -> Result<VolcengineImageGenerationResponse, SdkworkError> {
            *self.last_volcengine_image_request.lock().unwrap() = Some(body.clone());
            self.volcengine_image_response
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted volcengine image response".to_string(),
                })
        }

        async fn volcengine_create_video_task_body(
            &self,
            body: &serde_json::Value,
        ) -> Result<VolcengineContentGenerationTaskCreateResponse, SdkworkError> {
            *self.last_volcengine_video_request.lock().unwrap() = Some(body.clone());
            self.volcengine_video_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted volcengine video response".to_string(),
                })
        }

        async fn volcengine_retrieve_video_task(
            &self,
            task_id: &str,
        ) -> Result<VolcengineContentGenerationTask, SdkworkError> {
            *self.last_volcengine_video_retrieve_task_id.lock().unwrap() =
                Some(task_id.to_string());
            self.volcengine_video_retrieve_task
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| SdkworkError::HttpStatus {
                    status: 599,
                    body: "no scripted volcengine video retrieve response".to_string(),
                })
        }

        async fn alibaba_create_image_generation(
            &self,
            body: &AlibabaImageGenerationRequest,
        ) -> Result<AlibabaImageGenerationResponse, SdkworkError> {
            *self.last_alibaba_image_request.lock().unwrap() = Some(body.clone());
            scripted(
                self.alibaba_image_response.lock().unwrap().clone(),
                "alibaba image",
            )
        }

        async fn alibaba_retrieve_task(
            &self,
            task_id: &str,
        ) -> Result<AlibabaVideoGenerationTask, SdkworkError> {
            *self.last_alibaba_retrieve_task_id.lock().unwrap() = Some(task_id.to_string());
            scripted(self.alibaba_task.lock().unwrap().clone(), "alibaba task")
        }

        async fn alibaba_create_video_generation(
            &self,
            body: &AlibabaVideoGenerationRequest,
        ) -> Result<AlibabaVideoGenerationResponse, SdkworkError> {
            *self.last_alibaba_video_request.lock().unwrap() = Some(body.clone());
            scripted(
                self.alibaba_video_response.lock().unwrap().clone(),
                "alibaba video",
            )
        }

        async fn black_forest_labs_create_image_generation(
            &self,
            _model: &str,
            _body: &BlackForestLabsImageGenerationRequest,
        ) -> Result<BlackForestLabsImageGenerationTask, SdkworkError> {
            scripted(
                self.black_forest_labs_image_task.lock().unwrap().clone(),
                "black_forest_labs image",
            )
        }

        async fn black_forest_labs_retrieve_result(
            &self,
            id: &str,
        ) -> Result<BlackForestLabsImageGenerationTask, SdkworkError> {
            *self.last_black_forest_labs_result_id.lock().unwrap() = Some(id.to_string());
            scripted(
                self.black_forest_labs_image_task.lock().unwrap().clone(),
                "black_forest_labs result",
            )
        }

        async fn black_forest_labs_create_video_generation(
            &self,
            _body: &BlackForestLabsVideoGenerationRequest,
        ) -> Result<BlackForestLabsVideoGenerationTask, SdkworkError> {
            scripted(
                self.black_forest_labs_video_task.lock().unwrap().clone(),
                "black_forest_labs video",
            )
        }

        async fn runway_create_text_to_image(
            &self,
            body: &RunwayTextToImageRequest,
        ) -> Result<RunwayTaskAccepted, SdkworkError> {
            *self.last_runway_text_to_image_request.lock().unwrap() = Some(body.clone());
            scripted(
                self.runway_task_accepted.lock().unwrap().clone(),
                "runway image",
            )
        }

        async fn runway_create_text_to_video(
            &self,
            _body: &RunwayTextToVideoRequest,
        ) -> Result<RunwayTaskAccepted, SdkworkError> {
            scripted(
                self.runway_task_accepted.lock().unwrap().clone(),
                "runway text video",
            )
        }

        async fn runway_create_image_to_video(
            &self,
            _body: &RunwayImageToVideoRequest,
        ) -> Result<RunwayTaskAccepted, SdkworkError> {
            scripted(
                self.runway_task_accepted.lock().unwrap().clone(),
                "runway image video",
            )
        }

        async fn runway_retrieve_task(&self, _task_id: &str) -> Result<RunwayTask, SdkworkError> {
            scripted(self.runway_task.lock().unwrap().clone(), "runway task")
        }

        async fn stability_create_image(
            &self,
            mode: &str,
            body: &StabilityImageGenerationRequest,
        ) -> Result<StabilityImageGenerationResponse, SdkworkError> {
            *self.last_stability_image_request.lock().unwrap() =
                Some((mode.to_string(), body.clone()));
            scripted(
                self.stability_image_response.lock().unwrap().clone(),
                "stability image",
            )
        }

        async fn xai_create_image_generation(
            &self,
            _body: &XaiImageGenerationRequest,
        ) -> Result<XaiImageGenerationResponse, SdkworkError> {
            scripted(self.xai_image_response.lock().unwrap().clone(), "xai image")
        }

        async fn xai_create_image_edit(
            &self,
            _body: &XaiImageEditRequest,
        ) -> Result<XaiImageGenerationResponse, SdkworkError> {
            scripted(
                self.xai_image_response.lock().unwrap().clone(),
                "xai image edit",
            )
        }

        async fn xai_retrieve_image(
            &self,
            _request_id: &str,
        ) -> Result<XaiDeferredImageResponse, SdkworkError> {
            scripted(
                self.xai_image_task.lock().unwrap().clone(),
                "xai deferred image",
            )
        }

        async fn zhipu_create_image_generation(
            &self,
            _body: &ZhipuImageGenerationRequest,
        ) -> Result<ZhipuImageGenerationResponse, SdkworkError> {
            scripted(
                self.zhipu_image_response.lock().unwrap().clone(),
                "zhipu image",
            )
        }

        async fn luma_create_video_generation(
            &self,
            _body: &LumaVideoGenerationRequest,
        ) -> Result<LumaVideoGenerationTask, SdkworkError> {
            scripted(self.luma_task.lock().unwrap().clone(), "luma video")
        }

        async fn luma_retrieve_video_generation(
            &self,
            _generation_id: &str,
        ) -> Result<LumaVideoGenerationTask, SdkworkError> {
            scripted(
                self.luma_task.lock().unwrap().clone(),
                "luma video retrieve",
            )
        }

        async fn minimax_create_video_generation(
            &self,
            body: &MinimaxVideoGenerationRequest,
        ) -> Result<MinimaxVideoGenerationTask, SdkworkError> {
            *self.last_minimax_video_request.lock().unwrap() = Some(body.clone());
            scripted(
                self.minimax_video_task.lock().unwrap().clone(),
                "minimax video",
            )
        }

        async fn minimax_retrieve_video_generation(
            &self,
            _task_id: &str,
        ) -> Result<MinimaxVideoGenerationTask, SdkworkError> {
            scripted(
                self.minimax_video_task.lock().unwrap().clone(),
                "minimax video retrieve",
            )
        }

        async fn minimax_retrieve_file(
            &self,
            _file_id: &str,
        ) -> Result<MinimaxFileRetrieveResponse, SdkworkError> {
            scripted(self.minimax_file.lock().unwrap().clone(), "minimax file")
        }

        async fn pixverse_create_video_generation(
            &self,
            _body: &PixverseVideoGenerationRequest,
        ) -> Result<PixverseVideoGenerationResponse, SdkworkError> {
            scripted(
                self.pixverse_response.lock().unwrap().clone(),
                "pixverse create",
            )
        }

        async fn pixverse_retrieve_video_generation(
            &self,
            _video_id: &str,
        ) -> Result<PixverseVideoGenerationTask, SdkworkError> {
            scripted(self.pixverse_task.lock().unwrap().clone(), "pixverse task")
        }

        async fn xai_create_video_generation(
            &self,
            body: &XaiVideoGenerationRequest,
        ) -> Result<XaiVideoStartResponse, SdkworkError> {
            *self.last_xai_video_request.lock().unwrap() = serde_json::to_value(body).ok();
            scripted(
                self.xai_video_start.lock().unwrap().clone(),
                "xai video start",
            )
        }

        async fn xai_create_video_extension(
            &self,
            body: &XaiVideoExtensionRequest,
        ) -> Result<XaiVideoStartResponse, SdkworkError> {
            *self.last_xai_video_request.lock().unwrap() = serde_json::to_value(body).ok();
            scripted(
                self.xai_video_start.lock().unwrap().clone(),
                "xai video extension",
            )
        }

        async fn xai_retrieve_video_generation(
            &self,
            _request_id: &str,
        ) -> Result<XaiVideoGenerationTask, SdkworkError> {
            scripted(
                self.xai_video_task.lock().unwrap().clone(),
                "xai video task",
            )
        }

        async fn zhipu_create_video_generation(
            &self,
            body: &ZhipuVideoGenerationRequest,
        ) -> Result<ZhipuVideoGenerationTask, SdkworkError> {
            *self.last_zhipu_video_request.lock().unwrap() = Some(body.clone());
            scripted(self.zhipu_video_task.lock().unwrap().clone(), "zhipu video")
        }

        async fn zhipu_retrieve_video_generation(
            &self,
            _task_id: &str,
        ) -> Result<ZhipuVideoGenerationTask, SdkworkError> {
            scripted(
                self.zhipu_video_task.lock().unwrap().clone(),
                "zhipu video retrieve",
            )
        }

        async fn alibaba_create_speech(
            &self,
            body: &AlibabaSpeechRequest,
        ) -> Result<AlibabaSpeechEnvelope, SdkworkError> {
            *self.last_alibaba_speech_request.lock().unwrap() = Some(body.clone());
            scripted(
                self.alibaba_speech_response.lock().unwrap().clone(),
                "alibaba speech",
            )
        }

        async fn bytedance_create_speech(
            &self,
            body: &BytedanceSpeechRequest,
        ) -> Result<Vec<u8>, SdkworkError> {
            *self.last_bytedance_speech_request.lock().unwrap() = Some(body.clone());
            scripted(
                self.bytedance_speech_bytes.lock().unwrap().clone(),
                "bytedance speech",
            )
        }

        async fn bytedance_create_image_generation(
            &self,
            body: &BytedanceImageGenerationRequest,
        ) -> Result<BytedanceImageGenerationResponse, SdkworkError> {
            *self.last_bytedance_image_request.lock().unwrap() = Some(body.clone());
            scripted(
                self.bytedance_image_response.lock().unwrap().clone(),
                "bytedance image",
            )
        }

        async fn bytedance_create_video_task_body(
            &self,
            body: &serde_json::Value,
        ) -> Result<BytedanceVideoGenerationTask, SdkworkError> {
            *self.last_bytedance_video_request.lock().unwrap() = Some(body.clone());
            scripted(
                self.bytedance_video_task.lock().unwrap().clone(),
                "bytedance video",
            )
        }

        async fn bytedance_retrieve_video_task(
            &self,
            task_id: &str,
        ) -> Result<BytedanceVideoGenerationTask, SdkworkError> {
            *self.last_bytedance_video_retrieve_task_id.lock().unwrap() = Some(task_id.to_string());
            scripted(
                self.bytedance_video_retrieve_task.lock().unwrap().clone(),
                "bytedance video retrieve",
            )
        }
    }

    fn scripted<T>(value: Option<T>, name: &str) -> Result<T, SdkworkError> {
        value.ok_or_else(|| SdkworkError::HttpStatus {
            status: 599,
            body: format!("no scripted {name} response"),
        })
    }
}

#[cfg(test)]
mod caller_identity_tests {
    use super::*;

    fn service_settings() -> GatewaySettings {
        GatewaySettings {
            base_url: "http://127.0.0.1:9".to_owned(),
            api_key: Some("service-key".to_owned()),
            auth_token: Some("service-auth".to_owned()),
            access_token: Some("service-access".to_owned()),
        }
    }

    #[test]
    fn a_caller_bound_dispatch_sends_only_the_callers_dual_tokens() {
        let caller = CallerCredentials::new(
            Some("caller-auth".to_owned()),
            Some("caller-access".to_owned()),
        );
        let headers = media_credential_headers(&service_settings(), &caller);
        assert_eq!(
            headers,
            vec![
                ("Authorization", "Bearer caller-auth".to_owned()),
                ("Access-Token", "caller-access".to_owned()),
            ],
            "the caller's verified pair is the only credential on a user-scoped call"
        );
        assert!(
            !headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("x-api-key")),
            "a caller-bound call must not also present the deployment API key"
        );
    }

    #[test]
    fn a_caller_less_dispatch_keeps_the_declared_service_identity() {
        let headers = media_credential_headers(&service_settings(), &CallerCredentials::default());
        assert_eq!(headers, vec![("X-Api-Key", "service-key".to_owned())]);
    }

    #[test]
    fn pooled_clients_are_keyed_by_target_and_credential_fingerprint() {
        let a = CallerCredentials::new(Some("auth-a".to_owned()), None);
        let b = CallerCredentials::new(Some("auth-b".to_owned()), None);
        assert_ne!(
            client_key("http://target:8080", &a),
            client_key("http://target:8080", &b),
            "different callers never share a pooled client"
        );
        assert_eq!(
            client_key("http://target:8080", &a),
            client_key("http://target:8080", &a.clone())
        );
        assert_ne!(
            client_key("http://target-a:8080", &a),
            client_key("http://target-b:8080", &a)
        );
        assert_ne!(
            client_key("http://target:8080", &a),
            client_key("http://target:8080", &CallerCredentials::default()),
            "a service-identity client never mixes with a caller client"
        );
    }

    #[test]
    fn a_standalone_deployment_dispatches_to_its_authored_media_gateway() {
        // Regression: the dedicated media-gateway setting used to be passed as
        // the *authored public URL*, which `resolve` ignores in embedded mode.
        // Every `standalone` composition therefore booted with an empty provider
        // registry and answered 50201 for every generation command, even with
        // the origin authored in the topology.
        let resolved = resolve_media_base_url_with(
            Some("http://127.0.0.1:3900".to_owned()),
            None,
            Some("standalone"),
        )
        .expect("an authored media gateway override must survive the embedded short-circuit");
        assert_eq!(resolved, "http://127.0.0.1:3900");
    }

    #[test]
    fn a_standalone_deployment_without_an_override_reports_the_missing_setting() {
        let error = resolve_media_base_url_with(None, None, Some("standalone"))
            .expect_err("an embedded composition has no transport without an override");
        let message = error.to_string();
        assert!(
            message.contains("SDKWORK_GENERATIONS_MEDIA_GATEWAY_BASE_URL"),
            "the diagnostic must name the setting to configure: {message}"
        );
    }

    #[test]
    fn a_cloud_profile_still_prefers_the_explicit_override() {
        let resolved = resolve_media_base_url_with(
            Some("https://media.example".to_owned()),
            Some("https://api.example".to_owned()),
            Some("cloud"),
        )
        .expect("a split deployment resolves");
        assert_eq!(resolved, "https://media.example");
    }
}

#[cfg(test)]
mod bytedance_frame_tests {
    use super::bytedance_audio_from_frames;

    #[test]
    fn joins_ndjson_audio_frames_ordered_by_sequence() {
        // "AA==" -> [0], "AQ==" -> [1]; frames arrive out of order and the
        // final control frame carries no audio.
        let body = concat!(
            "{\"code\":0,\"data\":\"AQ==\",\"sequence\":2}\n",
            "{\"code\":0,\"data\":\"AA==\",\"sequence\":1}\n",
            "{\"code\":20000000,\"data\":\"\",\"sequence\":3}\n",
        );
        let audio = bytedance_audio_from_frames(body.as_bytes()).expect("frames aggregate");
        assert_eq!(audio, vec![0u8, 1u8]);
    }

    #[test]
    fn non_final_error_frame_is_reported() {
        let body = "{\"code\":45000000,\"message\":\"quota exceeded\"}\n";
        let error = bytedance_audio_from_frames(body.as_bytes()).expect_err("error frame fails");
        assert!(error.to_string().contains("quota exceeded"), "got: {error}");
    }

    #[test]
    fn a_response_without_audio_frames_fails() {
        let error = bytedance_audio_from_frames(b"{\"code\":20000000}\n")
            .expect_err("empty audio must fail");
        assert!(
            error.to_string().contains("no audio frames"),
            "got: {error}"
        );
    }
}
