//! Video generation vendor adapters.
//!
//! Supported vendor surfaces: OpenAI video (create/extend), Kling video
//! generation plus Kling avatar (digital human) and motion control (motion
//! mimicry), Vidu text/image/start-end to video plus the Vidu motion-sync
//! template, Volcengine content generation tasks, and Google Veo
//! (`generateVideos` long-running operations).

use std::sync::Arc;

use async_trait::async_trait;
use cloudrouter_open_sdk::models::{
    AlibabaAsyncTask, AlibabaVideoGenerationRequest, ArkImageSource,
    BlackForestLabsVideoGenerationRequest, KlingAvatarCreateRequest, KlingMotionControlRequest,
    KlingVideoGenerationRequest, LumaKeyframe, LumaKeyframes, LumaVideoGenerationRequest,
    LumaVideoGenerationTask, MinimaxVideoGenerationRequest, MinimaxVideoGenerationTask,
    OpenAiVideoCreateRequest, OpenAiVideoExtendRequest, PixverseVideoGenerationRequest,
    PixverseVideoGenerationTask, ProviderGeneratedMedia, RunwayImageToVideoRequest,
    RunwayTextToVideoRequest, ViduImageToVideoRequest, ViduReferenceToVideoRequest,
    ViduStartEndToVideoRequest, ViduTemplateRequest, ViduTextToVideoRequest,
    VolcengineContentGenerationTaskCreateRequest, VolcengineContentPart, XaiImageUrl,
    XaiVideoExtensionRequest, XaiVideoGenerationRequest, XaiVideoGenerationTask, XaiVideoInput,
    ZhipuVideoGenerationRequest, ZhipuVideoGenerationTask,
};
use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
use sdkwork_intelligence_generations_service::domain::models::{
    CreateGenerationCommandRequest, GenerationModality, GenerationRecord, GenerationResult,
    GenerationStatus, MediaResource,
};
use sdkwork_intelligence_generations_service::error::GenerationsError;
use sdkwork_intelligence_generations_service::ports::{
    GenerationDispatchOutcome, GenerationProvider, GenerationUsage,
};
use sdkwork_utils_rust::caller_identity::CallerCredentials;

use crate::gateway::{
    GeminiVideoGenerationRequest, GeminiVideoInstance, GeminiVideoParameters, MediaSdkGateway,
};
use crate::usage::{usage_from_media, usage_from_vidu_creations, MediaUsageKind};
use crate::vendor::{
    resolve_vendor, validate_video_aspect_ratio, validate_video_duration, GenerationCommandInputs,
};
use crate::{
    canceled_outcome, failed_outcome, pending_outcome, record_outcome, status_from_vendor,
    succeeded_outcome, task_event, vendor_failure_message, with_resolved_vendor,
};

/// Video generation provider dispatching through the media gateway.
pub struct VideoGenerationProviderAdapter {
    gateway: Arc<dyn MediaSdkGateway>,
    default_vendor: String,
}

impl VideoGenerationProviderAdapter {
    /// Create a video provider bound to a media gateway.
    pub fn new(gateway: Arc<dyn MediaSdkGateway>, default_vendor: impl Into<String>) -> Self {
        Self {
            gateway,
            default_vendor: default_vendor.into(),
        }
    }

    /// Caller-bound clone: the gateway carries the authenticated caller's dual
    /// tokens for this dispatch (`APP_SDK_INTEGRATION_SPEC.md` §5.2.1).
    fn bind_caller(&self, caller: &CallerCredentials) -> Self {
        Self {
            gateway: self.gateway.with_caller(caller),
            default_vendor: self.default_vendor.clone(),
        }
    }
}

#[async_trait]
impl GenerationProvider for VideoGenerationProviderAdapter {
    fn modality(&self) -> GenerationModality {
        GenerationModality::Video
    }

    fn operation_types(&self) -> Vec<&str> {
        vec![
            "text_to_video",
            "image_to_video",
            "video_extend",
            "avatar_video",
            "motion_mimicry",
        ]
    }

    fn vendor(&self) -> &str {
        &self.default_vendor
    }

    async fn dispatch(
        &self,
        record: &GenerationRecord,
        command: &CreateGenerationCommandRequest,
        context: &GenerationsRequestContext,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        // A user-initiated dispatch authenticates as the caller; a caller-less
        // (background/worker) dispatch keeps the declared service identity.
        let bound;
        let provider = if context.caller().is_empty() {
            self
        } else {
            bound = self.bind_caller(context.caller());
            &bound
        };
        let selection = resolve_vendor(command, &self.default_vendor);
        let inputs = GenerationCommandInputs::from_command(command, &selection);
        // The refresh path routes polling by record.source_provider; persist
        // the resolved vendor so the same surface that dispatched the task
        // also polls it, even when it differs from the adapter default.
        let record = with_resolved_vendor(record, &selection.vendor);
        // Operation support is vendor-scoped: without this guard a vendor
        // whose surface ignores the operation type would silently degrade an
        // avatar or motion-mimicry command into plain text-to-video.
        match record.operation_type.as_str() {
            "avatar_video" if selection.vendor != "kling" => {
                return Err(GenerationsError::InvalidInput(format!(
                    "avatar_video is not supported by vendor {:?}; supported vendors: kling",
                    selection.vendor
                )));
            }
            "motion_mimicry" if selection.vendor != "kling" && selection.vendor != "vidu" => {
                return Err(GenerationsError::InvalidInput(format!(
                    "motion_mimicry is not supported by vendor {:?}; supported vendors: kling, vidu",
                    selection.vendor
                )));
            }
            "video_extend"
                if !matches!(
                    selection.vendor.as_str(),
                    "openai" | "nano-banana" | "veo" | "xai"
                ) =>
            {
                return Err(GenerationsError::InvalidInput(format!(
                    "video_extend is not supported by vendor {:?}; supported vendors: openai, xai",
                    selection.vendor
                )));
            }
            _ => {}
        }
        if inputs.watermark.is_some()
            && !matches!(
                selection.vendor.as_str(),
                "vidu" | "volcengine" | "jimeng" | "zhipu"
            )
        {
            return Err(GenerationsError::InvalidInput(format!(
                "{:?} video surface does not support watermark; choose vidu, volcengine, jimeng, or zhipu",
                selection.vendor
            )));
        }
        match selection.vendor.as_str() {
            "openai" => dispatch_openai(provider, &record, &inputs).await,
            "nano-banana" | "veo" => dispatch_gemini(provider, &record, &inputs).await,
            "kling" => match record.operation_type.as_str() {
                "avatar_video" => {
                    dispatch_kling_avatar(provider, &record, &selection, &inputs).await
                }
                "motion_mimicry" => {
                    dispatch_kling_motion_control(provider, &record, &selection, &inputs).await
                }
                _ => dispatch_kling(provider, &record, &inputs).await,
            },
            "vidu" => match record.operation_type.as_str() {
                "motion_mimicry" => {
                    dispatch_vidu_motion_sync(provider, &record, &selection, &inputs).await
                }
                _ => dispatch_vidu(provider, &record, &inputs).await,
            },
            "volcengine" | "jimeng" => dispatch_volcengine(provider, &record, &inputs).await,
            "alibaba" => dispatch_alibaba(provider, &record, &inputs).await,
            "black_forest_labs" => dispatch_black_forest_labs(provider, &record, &inputs).await,
            "luma_ai" => dispatch_luma(provider, &record, &inputs).await,
            "minimax" => dispatch_minimax(provider, &record, &inputs).await,
            "pixverse" => dispatch_pixverse(provider, &record, &inputs).await,
            "runway" => dispatch_runway(provider, &record, &inputs).await,
            "xai" => dispatch_xai(provider, &record, &inputs).await,
            "zhipu" => dispatch_zhipu(provider, &record, &inputs).await,
            "bytedance" => dispatch_bytedance(provider, &record, &inputs).await,
            other => Err(GenerationsError::Provider(format!(
                "video vendor {other:?} is not supported by the generations provider adapter"
            ))),
        }
    }

    async fn retrieve(
        &self,
        record: &GenerationRecord,
        context: &GenerationsRequestContext,
    ) -> Result<Option<GenerationDispatchOutcome>, GenerationsError> {
        // Polling is a user-scoped continuation of dispatch and must carry the
        // same caller credentials. A caller-less handle would fall back to a
        // service API key that a standalone deployment does not provision, so
        // every asynchronous vendor would stay stuck on its query endpoint.
        let bound;
        let provider = if context.caller().is_empty() {
            self
        } else {
            bound = self.bind_caller(context.caller());
            &bound
        };
        let Some(task_id) = record
            .source_job_id
            .as_deref()
            .filter(|v| !v.trim().is_empty())
        else {
            return Ok(None);
        };
        let inputs = GenerationCommandInputs::default();
        match record.source_provider.as_deref().unwrap_or_default() {
            "openai" => {
                let video = provider
                    .gateway
                    .openai_retrieve_video(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                Ok(Some(outcome_from_openai_video(record, &video)))
            }
            "nano-banana" | "veo" | "google" | "gemini" => {
                let operation = provider
                    .gateway
                    .gemini_retrieve_video_operation(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                Ok(Some(outcome_from_gemini_operation(
                    record, &operation, &inputs,
                )))
            }
            "kling" => {
                let task = provider
                    .gateway
                    .kling_retrieve_video_generation(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                Ok(Some(outcome_from_media_task(
                    record,
                    "kling",
                    task.task_id.as_deref().or(task.id.as_deref()),
                    task.status.as_deref().or(task.state.as_deref()),
                    task.videos.clone().unwrap_or_default(),
                    task.error.as_ref().map(crate::task_error_message),
                    task.model.as_deref(),
                )))
            }
            "vidu" => {
                let task = provider
                    .gateway
                    .vidu_retrieve_video_creations(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                let results = vidu_results(record, &task);
                let usage = usage_from_vidu_creations("vidu", &inputs, &task);
                let err_code = task
                    .err_code
                    .as_deref()
                    .map(str::trim)
                    .filter(|code| !code.is_empty());
                Ok(Some(match status_from_vendor(task.state.as_deref()) {
                    GenerationStatus::Succeeded => {
                        if results.is_empty() {
                            failed_outcome(record, "vidu video task finished without media")
                        } else {
                            succeeded_outcome(record, results, Some(usage), Vec::new())
                        }
                    }
                    GenerationStatus::Failed => failed_outcome(
                        record,
                        &vendor_failure_message("vidu video task failed", err_code),
                    ),
                    GenerationStatus::Canceled => canceled_outcome(record),
                    _ if err_code.is_some() => failed_outcome(
                        record,
                        &vendor_failure_message("vidu video task failed", err_code),
                    ),
                    _ => pending_outcome(record, task_id, Vec::new()),
                }))
            }
            "volcengine" | "jimeng" => {
                let task = provider
                    .gateway
                    .volcengine_retrieve_video_task(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                let media = task
                    .content
                    .as_ref()
                    .and_then(|content| content.video_url.clone())
                    .map(|url| {
                        vec![ProviderGeneratedMedia {
                            url: Some(url),
                            ..Default::default()
                        }]
                    })
                    .unwrap_or_default();
                Ok(Some(outcome_from_media_task(
                    record,
                    "volcengine",
                    task.id.as_deref(),
                    task.status.as_deref(),
                    media,
                    task.error.as_ref().map(crate::task_error_message),
                    task.model.as_deref(),
                )))
            }
            "alibaba" => {
                let task = provider
                    .gateway
                    .alibaba_retrieve_task(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                let output = task.output.as_ref();
                let media = alibaba_video_media(output);
                let error = output
                    .and_then(|output| output.message.clone())
                    .or_else(|| output.and_then(|output| output.code.clone()));
                Ok(Some(outcome_from_media_task(
                    record,
                    "alibaba",
                    output.and_then(|output| output.task_id.as_deref()),
                    output.and_then(|output| output.task_status.as_deref()),
                    media,
                    error,
                    None,
                )))
            }
            "black_forest_labs" => {
                let task = provider
                    .gateway
                    .black_forest_labs_retrieve_result(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                Ok(Some(outcome_from_media_task(
                    record,
                    "black_forest_labs",
                    task.id.as_deref(),
                    task.status.as_deref(),
                    bfl_video_media(&task.result),
                    bfl_error(&task.details, &task.status),
                    None,
                )))
            }
            "luma_ai" => {
                let task = provider
                    .gateway
                    .luma_retrieve_video_generation(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                Ok(Some(outcome_from_media_task(
                    record,
                    "luma_ai",
                    task.id.as_deref(),
                    task.state.as_deref(),
                    luma_media(&task),
                    task.failure_reason.clone(),
                    task.model.as_deref(),
                )))
            }
            "minimax" => {
                let task = provider
                    .gateway
                    .minimax_retrieve_video_generation(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                minimax_video_retrieve_outcome(provider, record, task_id, &task).await
            }
            "pixverse" => {
                let task = provider
                    .gateway
                    .pixverse_retrieve_video_generation(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                Ok(Some(pixverse_outcome(record, task_id, &task)))
            }
            "runway" => {
                let task = provider
                    .gateway
                    .runway_retrieve_task(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                Ok(Some(outcome_from_media_task(
                    record,
                    "runway",
                    task.id.as_deref(),
                    task.status.as_deref(),
                    url_media(task.output.clone().unwrap_or_default()),
                    task.failure.clone().or(task.failure_code.clone()),
                    None,
                )))
            }
            "xai" => {
                let task = provider
                    .gateway
                    .xai_retrieve_video_generation(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                Ok(Some(outcome_from_media_task(
                    record,
                    "xai",
                    task.request_id.as_deref(),
                    Some(task.status.as_str()),
                    xai_video_media(&task),
                    xai_error_message(&task.error),
                    task.model.as_deref(),
                )))
            }
            "zhipu" => {
                let task = provider
                    .gateway
                    .zhipu_retrieve_video_generation(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                Ok(Some(outcome_from_media_task(
                    record,
                    "zhipu",
                    task.id.as_deref(),
                    task.task_status.as_deref(),
                    zhipu_video_media(&task),
                    None,
                    task.model.as_deref(),
                )))
            }
            "bytedance" => {
                let task = provider
                    .gateway
                    .bytedance_retrieve_video_task(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                let media = task
                    .content
                    .as_ref()
                    .and_then(|content| content.video_url.clone())
                    .map(|url| url_media(vec![url]))
                    .unwrap_or_default();
                Ok(Some(outcome_from_media_task(
                    record,
                    "bytedance",
                    task.id.as_deref(),
                    task.status.as_deref(),
                    media,
                    task.error.as_ref().map(crate::task_error_message),
                    task.model.as_deref(),
                )))
            }
            _ => Ok(None),
        }
    }
}

async fn dispatch_openai(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let openai_model = model_or_default(inputs, "sora-2");
    validate_video_duration("openai", &openai_model, &record.operation_type, inputs)
        .map_err(GenerationsError::InvalidInput)?;
    validate_video_aspect_ratio("openai", &openai_model, inputs)
        .map_err(GenerationsError::InvalidInput)?;
    if record.operation_type == "video_extend" {
        // `OpenAiVideoExtendRequest.video` is the *source video* and `.image`
        // is an optional companion frame. Assigning the reference image to both
        // fields sent an image URL as the video to extend.
        let Some(source_video) = inputs.first_reference_video() else {
            return Err(GenerationsError::InvalidInput(
                "video_extend requires a source video reference (parameters.referenceVideos, \
                 videoUrls, or drivingVideos)"
                    .to_string(),
            ));
        };
        let request = OpenAiVideoExtendRequest {
            prompt: inputs.prompt.clone(),
            video: source_video,
            seconds: inputs
                .duration_seconds
                .map(|value| (value as i64).to_string())
                .unwrap_or_else(|| "4".to_string()),
        };
        let video = adapter
            .gateway
            .openai_create_video_extension(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        return Ok(outcome_from_openai_video(record, &video));
    }
    if record.operation_type == "image_to_video" && inputs.first_reference_image().is_none() {
        return Err(GenerationsError::InvalidInput(
            "image_to_video requires a reference image".to_string(),
        ));
    }
    let request = OpenAiVideoCreateRequest {
        prompt: inputs.prompt.clone(),
        model: Some(model_or_default(inputs, "sora-2")),
        input_reference: inputs
            .first_reference_image()
            .map(|url| std::collections::HashMap::from([("image_url".to_string(), url)])),
        seconds: inputs
            .duration_seconds
            .map(|value| (value as i64).to_string()),
        // Sora takes an explicit pixel size, not an aspect ratio: map the
        // composer ratio + resolution tier onto the vendor's supported sizes.
        size: inputs.size.clone().or_else(|| openai_video_size(inputs)),
    };
    let video = adapter
        .gateway
        .openai_create_video(&request)
        .await
        .map_err(crate::media_sdk_error)?;
    Ok(outcome_from_openai_video(record, &video))
}

async fn dispatch_gemini(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    if record.operation_type == "video_extend" {
        return Err(GenerationsError::InvalidInput(
            "veo does not support video_extend".to_string(),
        ));
    }
    if record.operation_type == "image_to_video"
        || inputs.generation_mode.as_deref() == Some("image_to_video")
    {
        return Err(GenerationsError::InvalidInput(
            "veo image_to_video requires base64-encoded image input, which generation commands do not carry; use text_to_video".to_string(),
        ));
    }
    if matches!(
        inputs.generation_mode.as_deref(),
        Some("reference_to_video") | Some("start_end_frame")
    ) {
        return Err(GenerationsError::InvalidInput(
            "veo reference-driven video requires base64-encoded image input, which generation commands do not carry; use text_to_video".to_string(),
        ));
    }
    let model = model_or_default(inputs, "veo-3.0-generate-001");
    validate_video_duration("google", &model, &record.operation_type, inputs)
        .map_err(GenerationsError::InvalidInput)?;
    validate_video_aspect_ratio("google", &model, inputs)
        .map_err(GenerationsError::InvalidInput)?;
    let parameters = GeminiVideoParameters {
        aspect_ratio: inputs.aspect_ratio.clone(),
        duration_seconds: inputs.duration_seconds.map(|value| value as i64),
        person_generation: None,
    };
    let request = GeminiVideoGenerationRequest {
        instances: vec![GeminiVideoInstance {
            prompt: inputs.prompt.clone(),
            image: None,
        }],
        parameters: Some(parameters),
    };
    let operation = adapter
        .gateway
        .gemini_create_video_generation(&model, &request)
        .await
        .map_err(crate::media_sdk_error)?;
    Ok(outcome_from_gemini_operation(record, &operation, inputs))
}

/// Builds the dispatch outcome for a Veo long-running operation envelope:
/// finished with media becomes a succeeded outcome, a finished error becomes
/// a failure, and anything else stays pending on the operation name.
fn outcome_from_gemini_operation(
    record: &GenerationRecord,
    operation: &crate::gateway::GeminiVideoOperation,
    inputs: &GenerationCommandInputs,
) -> GenerationDispatchOutcome {
    if operation.done {
        if let Some(error) = operation.error.as_ref() {
            return failed_outcome(
                record,
                &error
                    .message
                    .clone()
                    .unwrap_or_else(|| "veo video operation failed".to_string()),
            );
        }
        let uris = operation.video_uris();
        if uris.is_empty() {
            return failed_outcome(
                record,
                &operation
                    .filtered_reason()
                    .unwrap_or_else(|| "veo video operation finished without media".to_string()),
            );
        }
        let results = uris.iter().map(|uri| video_result(record, uri)).collect();
        let mut usage = GenerationUsage::new("google");
        usage.model = record
            .source_job_id
            .as_deref()
            .and_then(extract_model_from_operation_name);
        usage.video_seconds = inputs.duration_seconds.unwrap_or(0.0);
        succeeded_outcome(record, results, Some(usage), Vec::new())
    } else {
        let Some(operation_name) = operation
            .operation_name()
            .map(str::to_owned)
            .or_else(|| record.source_job_id.clone())
        else {
            return failed_outcome(record, "veo operation response is missing name");
        };
        pending_outcome(
            record,
            &operation_name,
            vec![task_event(record, &operation_name)],
        )
    }
}

/// Extracts the model id from a Veo operation resource name
/// (`models/{model}/operations/{operation}`).
fn extract_model_from_operation_name(operation_name: &str) -> Option<String> {
    let trimmed = operation_name.trim().trim_start_matches('/');
    let model = trimmed.strip_prefix("models/")?.split('/').next()?.trim();
    (!model.is_empty()).then(|| model.to_owned())
}

async fn dispatch_kling(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    validate_video_duration("kuaishou", &inputs.model, &record.operation_type, inputs)
        .map_err(GenerationsError::InvalidInput)?;
    validate_video_aspect_ratio("kuaishou", &inputs.model, inputs)
        .map_err(GenerationsError::InvalidInput)?;
    // Kling's first/last-frame surface is `image` + `image_tail`; the second
    // catalog reference is the end frame when the caller did not send a
    // dedicated tail. Kling has no resolution field: the render tier maps onto
    // its `mode` (`std` = 720p, `pro` = 1080p and above).
    let generation_mode = inputs
        .generation_mode
        .as_deref()
        .unwrap_or(record.operation_type.as_str());
    let references: Vec<String> = inputs
        .reference_images
        .iter()
        .filter(|value| !value.trim().is_empty())
        .cloned()
        .collect();
    let image_tail = inputs
        .reference_image_tail
        .clone()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            (generation_mode == "start_end_frame")
                .then(|| references.get(1).cloned())
                .flatten()
        });
    let mode = inputs.mode.clone().or_else(|| {
        match inputs
            .resolution
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("720p") => Some("std".to_string()),
            Some("1080p") | Some("2k") | Some("4k") => Some("pro".to_string()),
            _ => None,
        }
    });
    let request = KlingVideoGenerationRequest {
        aspect_ratio: inputs.aspect_ratio.clone(),
        callback_url: None,
        cfg_scale: inputs.cfg_scale,
        duration: inputs.duration_seconds.map(|value| value as i64),
        image: inputs
            .first_reference_image()
            .or_else(|| references.first().cloned()),
        image_tail,
        mode,
        model: (!inputs.model.is_empty()).then(|| inputs.model.clone()),
        negative_prompt: inputs.negative_prompt.clone(),
        prompt: inputs.prompt.clone(),
    };
    let task = adapter
        .gateway
        .kling_create_video_generation(&request)
        .await
        .map_err(crate::media_sdk_error)?;
    finish_media_task_dispatch(
        record,
        "kling",
        inputs,
        task.task_id.as_deref().or(task.id.as_deref()),
        task.status.as_deref().or(task.state.as_deref()),
        task.videos.clone().unwrap_or_default(),
        task.error.as_ref().map(crate::task_error_message),
    )
}

/// Kling avatar (digital human): character image + driving audio (URL or tts
/// text) 鈫?talking video task.
async fn dispatch_kling_avatar(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    selection: &crate::vendor::VendorSelection,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let Some(human_image) = inputs.first_reference_image() else {
        return Err(GenerationsError::InvalidInput(
            "kling avatar_video requires a character reference image".to_string(),
        ));
    };
    let audio_url = inputs.audio_url.clone();
    let audio_text = inputs
        .audio_text
        .clone()
        .or_else(|| (!inputs.prompt.is_empty()).then(|| inputs.prompt.clone()));
    if audio_url.is_none() && audio_text.is_none() {
        return Err(GenerationsError::InvalidInput(
            "kling avatar_video requires an audioUrl or driving text".to_string(),
        ));
    }
    let voice_mode = if audio_url.is_some() { "audio" } else { "tts" }.to_string();
    let request = KlingAvatarCreateRequest {
        audio_url,
        callback_url: None,
        human_image,
        model_name: (!selection.model.is_empty()).then(|| selection.model.clone()),
        prompt: (!inputs.prompt.is_empty()).then(|| inputs.prompt.clone()),
        text: if voice_mode == "tts" {
            audio_text
        } else {
            None
        },
        voice_id: inputs.voice_id.clone().or_else(|| inputs.voice.clone()),
        voice_language: inputs.language.clone(),
        voice_mode: Some(voice_mode),
    };
    let task = adapter
        .gateway
        .kling_create_avatar(&request)
        .await
        .map_err(crate::media_sdk_error)?;
    finish_media_task_dispatch(
        record,
        "kling",
        inputs,
        task.task_id.as_deref().or(task.id.as_deref()),
        task.status.as_deref().or(task.state.as_deref()),
        task.videos.clone().unwrap_or_default(),
        task.error.as_ref().map(crate::task_error_message),
    )
}

/// Kling motion control (motion mimicry): character image + performance
/// reference video 鈫?video task.
async fn dispatch_kling_motion_control(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    selection: &crate::vendor::VendorSelection,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let Some(image) = inputs.first_reference_image() else {
        return Err(GenerationsError::InvalidInput(
            "kling motion_mimicry requires a character reference image".to_string(),
        ));
    };
    let Some(video) = inputs.reference_videos.first().cloned() else {
        return Err(GenerationsError::InvalidInput(
            "kling motion_mimicry requires a motion reference video".to_string(),
        ));
    };
    let request = KlingMotionControlRequest {
        callback_url: None,
        image,
        model_name: (!selection.model.is_empty()).then(|| selection.model.clone()),
        prompt: (!inputs.prompt.is_empty()).then(|| inputs.prompt.clone()),
        video,
    };
    let task = adapter
        .gateway
        .kling_create_motion_control(&request)
        .await
        .map_err(crate::media_sdk_error)?;
    finish_media_task_dispatch(
        record,
        "kling",
        inputs,
        task.task_id.as_deref().or(task.id.as_deref()),
        task.status.as_deref().or(task.state.as_deref()),
        task.videos.clone().unwrap_or_default(),
        task.error.as_ref().map(crate::task_error_message),
    )
}

/// Vidu motion-sync template (motion mimicry): character images + motion
/// reference videos 鈫?video task.
async fn dispatch_vidu_motion_sync(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    selection: &crate::vendor::VendorSelection,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    if inputs.reference_images.is_empty() {
        return Err(GenerationsError::InvalidInput(
            "vidu motion_mimicry requires a character reference image".to_string(),
        ));
    }
    if inputs.reference_videos.is_empty() {
        return Err(GenerationsError::InvalidInput(
            "vidu motion_mimicry requires a motion reference video".to_string(),
        ));
    }
    let template = if selection.model.trim().is_empty() {
        "motion_control_2".to_string()
    } else {
        selection.model.clone()
    };
    let request = ViduTemplateRequest {
        aspect_ratio: inputs.aspect_ratio.clone(),
        callback_url: None,
        images: inputs.reference_images.clone(),
        payload: None,
        prompt: (!inputs.prompt.is_empty()).then(|| inputs.prompt.clone()),
        seed: inputs.seed,
        template,
        video_urls: Some(inputs.reference_videos.clone()),
        watermark: inputs.watermark,
        ..Default::default()
    };
    let task = adapter
        .gateway
        .vidu_create_template(&request)
        .await
        .map_err(crate::media_sdk_error)?;
    let Some(task_id) = task
        .task_id
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    else {
        return Err(GenerationsError::Provider(
            "vidu task response is missing task_id".to_string(),
        ));
    };
    Ok(pending_outcome(
        record,
        task_id,
        vec![task_event(record, task_id)],
    ))
}

async fn dispatch_vidu(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let model = model_or_default(inputs, "viduq1");
    validate_video_duration("vidu", &model, &record.operation_type, inputs)
        .map_err(GenerationsError::InvalidInput)?;
    validate_video_aspect_ratio("vidu", &model, inputs).map_err(GenerationsError::InvalidInput)?;
    // The precise catalog generation mode wins over the app API operation: the
    // app API only routes text_to_video / image_to_video / video_extend, while
    // Vidu exposes reference-to-video and start-end-frame surfaces of its own.
    let mode = inputs
        .generation_mode
        .as_deref()
        .unwrap_or(record.operation_type.as_str());
    let task = match mode {
        "text_to_video" => {
            let request = ViduTextToVideoRequest {
                aspect_ratio: inputs.aspect_ratio.clone(),
                audio: inputs.audio,
                callback_url: None,
                duration: inputs.duration_seconds.map(|value| value as i64),
                model: model.clone(),
                payload: None,
                prompt: inputs.prompt.clone(),
                resolution: inputs.vidu_resolution(),
                seed: inputs.seed,
                watermark: inputs.watermark,
                ..Default::default()
            };
            adapter
                .gateway
                .vidu_create_text_to_video(&request)
                .await
                .map_err(crate::media_sdk_error)?
        }
        "reference_to_video" => {
            let references: Vec<String> = inputs
                .reference_images
                .iter()
                .filter(|value| !value.trim().is_empty())
                .cloned()
                .collect();
            if references.is_empty() {
                return Err(GenerationsError::InvalidInput(
                    "vidu reference_to_video requires at least one reference image".to_string(),
                ));
            }
            let request = ViduReferenceToVideoRequest {
                aspect_ratio: inputs.aspect_ratio.clone(),
                audio: inputs.audio,
                callback_url: None,
                duration: inputs.duration_seconds.map(|value| value as i64),
                images: references,
                model: model.clone(),
                payload: None,
                prompt: Some(inputs.prompt.clone()).filter(|value| !value.is_empty()),
                resolution: inputs.vidu_resolution(),
                seed: inputs.seed,
                watermark: inputs.watermark,
                ..Default::default()
            };
            adapter
                .gateway
                .vidu_create_reference_to_video(&request)
                .await
                .map_err(crate::media_sdk_error)?
        }
        "image_to_video" => {
            if inputs.reference_images.is_empty() {
                return Err(GenerationsError::InvalidInput(
                    "vidu image_to_video requires at least one reference image".to_string(),
                ));
            }
            let request = ViduImageToVideoRequest {
                audio: inputs.audio,
                callback_url: None,
                duration: inputs.duration_seconds.map(|value| value as i64),
                images: inputs.reference_images.clone(),
                model: model.clone(),
                payload: None,
                prompt: Some(inputs.prompt.clone()).filter(|value| !value.is_empty()),
                resolution: inputs.vidu_resolution(),
                seed: inputs.seed,
                watermark: inputs.watermark,
                ..Default::default()
            };
            adapter
                .gateway
                .vidu_create_image_to_video(&request)
                .await
                .map_err(crate::media_sdk_error)?
        }
        other => {
            if other != "start_end_frame" {
                return Err(GenerationsError::InvalidInput(format!(
                    "vidu does not support generation mode {other:?}"
                )));
            }
            // Vidu's start-end surface carries both frames in one list:
            // `images` is documented as "Start and end image URLs".
            let frames: Vec<String> = inputs
                .reference_images
                .iter()
                .filter(|value| !value.trim().is_empty())
                .cloned()
                .collect();
            let start = inputs
                .first_reference_image()
                .or_else(|| frames.first().cloned());
            let end = inputs
                .reference_image_tail
                .clone()
                .filter(|value| !value.trim().is_empty())
                .or_else(|| frames.get(1).cloned());
            let (Some(start_frame), Some(end_frame)) = (start, end) else {
                return Err(GenerationsError::InvalidInput(
                    "vidu start-end video requires first and last frame references \
                     (parameters.referenceImages with two entries, or imageTail/lastFrame)"
                        .to_string(),
                ));
            };
            let request = ViduStartEndToVideoRequest {
                audio: inputs.audio,
                callback_url: None,
                duration: inputs.duration_seconds.map(|value| value as i64),
                images: vec![start_frame, end_frame],
                model: model.clone(),
                payload: None,
                prompt: Some(inputs.prompt.clone()).filter(|value| !value.is_empty()),
                resolution: inputs.vidu_resolution(),
                seed: inputs.seed,
                watermark: inputs.watermark,
                ..Default::default()
            };
            adapter
                .gateway
                .vidu_create_start_end_to_video(&request)
                .await
                .map_err(crate::media_sdk_error)?
        }
    };
    let Some(task_id) = task
        .task_id
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    else {
        return Err(GenerationsError::Provider(
            "vidu task response is missing task_id".to_string(),
        ));
    };
    Ok(pending_outcome(
        record,
        task_id,
        vec![task_event(record, task_id)],
    ))
}

async fn dispatch_volcengine(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let body = seedance_video_task_body(record, inputs)?;
    let response = adapter
        .gateway
        .volcengine_create_video_task_body(&body)
        .await
        .map_err(crate::media_sdk_error)?;
    let Some(task_id) = response
        .id
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    else {
        return Err(GenerationsError::Provider(
            "volcengine task response is missing task_id".to_string(),
        ));
    };
    Ok(pending_outcome(
        record,
        task_id,
        vec![task_event(record, task_id)],
    ))
}

/// ByteDance's catalog Seedance route (`/bytedance/api/v3/contents/generations/
/// tasks`) speaks the same body as Volcengine Ark but is a separate CloudRouter
/// api code/account binding.
async fn dispatch_bytedance(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let body = seedance_video_task_body(record, inputs)?;
    let response = adapter
        .gateway
        .bytedance_create_video_task_body(&body)
        .await
        .map_err(crate::media_sdk_error)?;
    let Some(task_id) = response
        .id
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    else {
        return Err(GenerationsError::Provider(
            "bytedance task response is missing task_id".to_string(),
        ));
    };
    Ok(pending_outcome(
        record,
        task_id,
        vec![task_event(record, task_id)],
    ))
}

/// Build the Seedance create body shared by the Volcengine and ByteDance task
/// routes (`/volcengine/...` and `/bytedance/...` speak the same body).
fn seedance_video_task_body(
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<serde_json::Value, GenerationsError> {
    // Seedance's `content` array carries every media reference as its own part
    // ahead of the prompt text. The `role` decides what the reference means:
    // first/last-frame tasks must mark the frames, while reference-to-video
    // tasks send every image as `reference_image`.
    validate_video_duration("bytedance", &inputs.model, &record.operation_type, inputs)
        .map_err(GenerationsError::InvalidInput)?;
    validate_video_aspect_ratio("bytedance", &inputs.model, inputs)
        .map_err(GenerationsError::InvalidInput)?;
    let references: Vec<String> = inputs
        .reference_images
        .iter()
        .filter(|value| !value.trim().is_empty())
        .cloned()
        .collect();
    let generation_mode = inputs
        .generation_mode
        .as_deref()
        .unwrap_or(record.operation_type.as_str());
    let mut content: Vec<VolcengineContentPart> = Vec::new();
    let push_image = |reference: &str, role: &str, content: &mut Vec<VolcengineContentPart>| {
        content.push(VolcengineContentPart {
            image_url: Some(ArkImageSource {
                url: reference.to_string(),
            }),
            role: Some(role.to_string()),
            r#type: "image_url".to_string(),
            ..Default::default()
        });
    };
    match generation_mode {
        "start_end_frame" => {
            let start = inputs
                .first_reference_image()
                .or_else(|| references.first().cloned());
            let end = inputs
                .reference_image_tail
                .clone()
                .filter(|value| !value.trim().is_empty())
                .or_else(|| references.get(1).cloned());
            match (start, end) {
                (Some(start), Some(end)) => {
                    push_image(&start, "first_frame", &mut content);
                    push_image(&end, "last_frame", &mut content);
                }
                _ => {
                    return Err(GenerationsError::InvalidInput(
                        "seedance start_end_frame requires first and last frame references"
                            .to_string(),
                    ))
                }
            }
        }
        "reference_to_video" => {
            if references.is_empty() {
                return Err(GenerationsError::InvalidInput(
                    "seedance reference_to_video requires at least one reference image".to_string(),
                ));
            }
            for reference in &references {
                push_image(reference, "reference_image", &mut content);
            }
        }
        _ => {
            // A precise `image_to_video` command marks its single source frame;
            // commands that name no generation mode keep the historical shape
            // (every reference forwarded as `reference_image`).
            if inputs.generation_mode.as_deref() == Some("image_to_video") {
                if let Some(first) = inputs
                    .first_reference_image()
                    .or_else(|| references.first().cloned())
                {
                    push_image(&first, "first_frame", &mut content);
                }
            } else {
                for reference in &references {
                    push_image(reference, "reference_image", &mut content);
                }
            }
        }
    }
    for video in inputs
        .reference_videos
        .iter()
        .filter(|value| !value.trim().is_empty())
    {
        content.push(VolcengineContentPart {
            video_url: Some(cloudrouter_open_sdk::models::ArkVideoSource {
                url: video.to_string(),
            }),
            role: Some("reference_video".to_string()),
            r#type: "video_url".to_string(),
            ..Default::default()
        });
    }
    if let Some(audio) = inputs
        .audio_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        content.push(VolcengineContentPart {
            audio_url: Some(cloudrouter_open_sdk::models::ArkAudioSource {
                url: audio.to_string(),
            }),
            role: Some("reference_audio".to_string()),
            r#type: "audio_url".to_string(),
            ..Default::default()
        });
    }
    content.push(VolcengineContentPart {
        text: Some(inputs.prompt.clone()),
        r#type: "text".to_string(),
        ..Default::default()
    });
    let request = VolcengineContentGenerationTaskCreateRequest {
        callback_url: None,
        content,
        model: model_or_default(inputs, "doubao-seedance-1-0-lite-t2v-250428"),
        ..Default::default()
    };
    let mut body = serde_json::to_value(&request).map_err(|error| {
        GenerationsError::Internal(format!("seedance request failed to serialize: {error}"))
    })?;
    // Official Volcengine Ark Seedance contract: the render knobs ride as
    // top-level body fields. The previous dispatch dropped them, so the
    // vendor rendered its defaults and the gateway could not see the
    // resolution/duration for tier pricing or the prepaid hold.
    if let Some(resolution) = inputs
        .resolution
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        body["resolution"] = serde_json::Value::String(resolution.to_ascii_lowercase());
    }
    if let Some(ratio) = inputs
        .aspect_ratio
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        body["ratio"] = serde_json::Value::String(ratio.to_string());
    }
    if let Some(duration) = inputs.duration_seconds.filter(|value| *value > 0.0) {
        body["duration"] = serde_json::json!(duration as i64);
    }
    // Seedance returns synchronized audio by default; an explicit picker
    // choice must reach the vendor body so the render matches the UI toggle.
    if let Some(audio) = inputs.audio {
        body["generate_audio"] = serde_json::Value::Bool(audio);
    }
    if let Some(seed) = inputs.seed {
        body["seed"] = serde_json::json!(seed);
    }
    if let Some(watermark) = inputs.watermark {
        body["watermark"] = serde_json::Value::Bool(watermark);
    }
    Ok(body)
}

// -- Additional vendor video surfaces ---------------------------------------

fn required_video_model(
    inputs: &GenerationCommandInputs,
    vendor: &str,
) -> Result<String, GenerationsError> {
    let model = inputs.model.trim();
    if model.is_empty() {
        Err(GenerationsError::InvalidInput(format!(
            "{vendor} video requires a model id; pass the catalog model"
        )))
    } else {
        Ok(model.to_string())
    }
}

fn video_duration_seconds(inputs: &GenerationCommandInputs, default: f64) -> i64 {
    inputs
        .duration_seconds
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(default)
        .round()
        .max(1.0) as i64
}

fn first_video_reference_image(inputs: &GenerationCommandInputs) -> Option<String> {
    inputs.first_frame_image.clone().or_else(|| {
        inputs
            .reference_images
            .iter()
            .find(|url| !url.trim().is_empty())
            .cloned()
    })
}

fn url_media(urls: Vec<String>) -> Vec<ProviderGeneratedMedia> {
    urls.into_iter()
        .filter(|url| !url.trim().is_empty())
        .map(|url| ProviderGeneratedMedia {
            url: Some(url.trim().to_string()),
            ..Default::default()
        })
        .collect()
}

fn alibaba_video_media(output: Option<&AlibabaAsyncTask>) -> Vec<ProviderGeneratedMedia> {
    let Some(output) = output else {
        return Vec::new();
    };
    let mut media = output.results.clone().unwrap_or_default();
    if media.is_empty() {
        if let Some(url) = output
            .video_url
            .clone()
            .filter(|url| !url.trim().is_empty())
        {
            media.push(ProviderGeneratedMedia {
                url: Some(url),
                ..Default::default()
            });
        }
    }
    media
}

fn bfl_video_media(
    result: &Option<std::collections::HashMap<String, String>>,
) -> Vec<ProviderGeneratedMedia> {
    let Some(result) = result else {
        return Vec::new();
    };
    let mut media = Vec::new();
    for key in ["video", "sample", "url", "image"] {
        if let Some(url) = result.get(key).map(|value| value.trim()) {
            if !url.is_empty()
                && !media
                    .iter()
                    .any(|entry: &ProviderGeneratedMedia| entry.url.as_deref() == Some(url))
            {
                media.push(ProviderGeneratedMedia {
                    url: Some(url.to_string()),
                    ..Default::default()
                });
            }
        }
    }
    media
}

fn bfl_error(
    details: &Option<std::collections::HashMap<String, String>>,
    status: &Option<String>,
) -> Option<String> {
    let detail = details.as_ref().and_then(|details| {
        if details.is_empty() {
            None
        } else {
            Some(
                details
                    .iter()
                    .map(|(key, value)| format!("{key}: {value}"))
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        }
    });
    detail.or_else(|| {
        status
            .as_deref()
            .filter(|value| value.eq_ignore_ascii_case("error"))
            .map(|_| "black_forest_labs task failed".to_string())
    })
}

fn luma_media(task: &LumaVideoGenerationTask) -> Vec<ProviderGeneratedMedia> {
    task.assets
        .as_ref()
        .and_then(|assets| assets.video.clone())
        .filter(|url| !url.trim().is_empty())
        .map(|url| {
            vec![ProviderGeneratedMedia {
                url: Some(url),
                ..Default::default()
            }]
        })
        .unwrap_or_default()
}

fn xai_video_media(task: &XaiVideoGenerationTask) -> Vec<ProviderGeneratedMedia> {
    task.video
        .as_ref()
        .and_then(|video| {
            video
                .url
                .clone()
                .filter(|url| !url.trim().is_empty())
                .or_else(|| {
                    video
                        .file_id
                        .clone()
                        .filter(|id| !id.trim().is_empty())
                        .map(|id| format!("xai-file:{id}"))
                })
        })
        .map(|url| {
            vec![ProviderGeneratedMedia {
                url: Some(url),
                ..Default::default()
            }]
        })
        .unwrap_or_default()
}

fn xai_error_message(error: &Option<std::collections::HashMap<String, String>>) -> Option<String> {
    let error = error.as_ref().filter(|error| !error.is_empty())?;
    Some(
        error
            .iter()
            .map(|(key, value)| format!("{key}: {value}"))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

fn zhipu_video_media(task: &ZhipuVideoGenerationTask) -> Vec<ProviderGeneratedMedia> {
    url_media(
        task.video_result
            .iter()
            .flatten()
            .filter_map(|result| result.url.clone())
            .collect(),
    )
}

async fn dispatch_alibaba(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    if !matches!(
        record.operation_type.as_str(),
        "text_to_video" | "image_to_video"
    ) {
        return Err(GenerationsError::InvalidInput(format!(
            "alibaba video does not support operation {:?}",
            record.operation_type
        )));
    }
    let model = required_video_model(inputs, "alibaba")?;
    let mut input = std::collections::HashMap::new();
    if !inputs.prompt.trim().is_empty() {
        input.insert("prompt".to_string(), inputs.prompt.clone());
    }
    if let Some(negative) = inputs
        .negative_prompt
        .clone()
        .filter(|value| !value.trim().is_empty())
    {
        input.insert("negative_prompt".to_string(), negative);
    }
    if record.operation_type == "image_to_video" {
        let Some(image) = first_video_reference_image(inputs) else {
            return Err(GenerationsError::InvalidInput(
                "alibaba image_to_video requires a reference image".to_string(),
            ));
        };
        input.insert("img_url".to_string(), image);
    }
    let mut parameters = std::collections::HashMap::new();
    if let Some(resolution) = inputs
        .resolution
        .clone()
        .filter(|value| !value.trim().is_empty())
    {
        parameters.insert("resolution".to_string(), resolution);
    }
    if inputs.duration_seconds.is_some() {
        parameters.insert(
            "duration".to_string(),
            video_duration_seconds(inputs, 5.0).to_string(),
        );
    }
    if let Some(seed) = inputs.seed {
        parameters.insert("seed".to_string(), seed.to_string());
    }
    if let Some(audio) = inputs.audio {
        parameters.insert("audio".to_string(), audio.to_string());
    }
    let request = AlibabaVideoGenerationRequest {
        model: model.clone(),
        input,
        parameters: (!parameters.is_empty()).then_some(parameters),
    };
    let response = adapter
        .gateway
        .alibaba_create_video_generation(&request)
        .await
        .map_err(crate::media_sdk_error)?;
    if let Some(code) = response
        .code
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty())
    {
        return Err(GenerationsError::Provider(vendor_failure_message(
            "alibaba video submission failed",
            Some(code),
        )));
    }
    let output = response.output.as_ref();
    finish_media_task_dispatch(
        record,
        "alibaba",
        inputs,
        output.and_then(|output| output.task_id.as_deref()),
        output.and_then(|output| output.task_status.as_deref()),
        alibaba_video_media(output),
        output
            .and_then(|output| output.message.clone())
            .or(response.message),
    )
}

async fn dispatch_black_forest_labs(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let mode = match record.operation_type.as_str() {
        "text_to_video" => "t2v",
        "image_to_video" => "i2v",
        "video_extend" => "v2v",
        other => {
            return Err(GenerationsError::InvalidInput(format!(
                "black_forest_labs video does not support operation {other:?}"
            )));
        }
    };
    let mut keyframes = None;
    if mode == "i2v" {
        let Some(image) = first_video_reference_image(inputs) else {
            return Err(GenerationsError::InvalidInput(
                "black_forest_labs image_to_video requires a reference image".to_string(),
            ));
        };
        keyframes = Some(
            inputs
                .reference_image_tail
                .clone()
                .filter(|tail| !tail.trim().is_empty())
                .map(|tail| serde_json::json!([image.clone(), tail]).to_string())
                .unwrap_or(image),
        );
    }
    let start_video = (mode == "v2v").then(|| {
        inputs
            .reference_videos
            .iter()
            .find(|url| !url.trim().is_empty())
            .cloned()
            .or_else(|| {
                inputs
                    .audio_url
                    .clone()
                    .filter(|url| !url.trim().is_empty())
            })
    });
    if mode == "v2v" && start_video.is_none() {
        return Err(GenerationsError::InvalidInput(
            "black_forest_labs video_extend requires a reference video".to_string(),
        ));
    }
    let duration = inputs
        .duration_seconds
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| value.round() as i64);
    let request = BlackForestLabsVideoGenerationRequest {
        mode: mode.to_string(),
        prompt: (!inputs.prompt.trim().is_empty()).then(|| inputs.prompt.clone()),
        aspect_ratio: inputs.aspect_ratio.clone(),
        duration,
        resolution: inputs.resolution.clone(),
        keyframes,
        start_video: start_video.flatten(),
        generate_audio: inputs.audio,
        ..Default::default()
    };
    let task = adapter
        .gateway
        .black_forest_labs_create_video_generation(&request)
        .await
        .map_err(crate::media_sdk_error)?;
    let media = bfl_video_media(&task.result);
    let error = bfl_error(&task.details, &task.status);
    finish_media_task_dispatch(
        record,
        "black_forest_labs",
        inputs,
        task.id.as_deref(),
        task.status.as_deref(),
        media,
        error,
    )
}

async fn dispatch_luma(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let model = required_video_model(inputs, "luma_ai")?;
    let keyframes = match record.operation_type.as_str() {
        "text_to_video" => None,
        "image_to_video" => {
            let Some(image) = first_video_reference_image(inputs) else {
                return Err(GenerationsError::InvalidInput(
                    "luma_ai image_to_video requires a reference image".to_string(),
                ));
            };
            Some(LumaKeyframes {
                frame0: Some(LumaKeyframe {
                    r#type: "image".to_string(),
                    url: Some(image),
                    id: None,
                }),
                frame1: inputs
                    .reference_image_tail
                    .clone()
                    .or_else(|| {
                        inputs
                            .reference_images
                            .iter()
                            .filter(|url| !url.trim().is_empty())
                            .nth(1)
                            .cloned()
                    })
                    .map(|tail| LumaKeyframe {
                        r#type: "image".to_string(),
                        url: Some(tail),
                        id: None,
                    }),
            })
        }
        other => {
            return Err(GenerationsError::InvalidInput(format!(
                "luma_ai video does not support operation {other:?}"
            )));
        }
    };
    let request = LumaVideoGenerationRequest {
        model: model.clone(),
        prompt: (!inputs.prompt.trim().is_empty()).then(|| inputs.prompt.clone()),
        aspect_ratio: inputs.aspect_ratio.clone(),
        resolution: inputs.resolution.clone(),
        duration: inputs
            .duration_seconds
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| format!("{}s", value.round() as i64)),
        keyframes,
        ..Default::default()
    };
    let task = adapter
        .gateway
        .luma_create_video_generation(&request)
        .await
        .map_err(crate::media_sdk_error)?;
    finish_media_task_dispatch(
        record,
        "luma_ai",
        inputs,
        task.id.as_deref(),
        task.state.as_deref(),
        luma_media(&task),
        task.failure_reason.clone(),
    )
}

async fn dispatch_minimax(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    if !matches!(
        record.operation_type.as_str(),
        "text_to_video" | "image_to_video"
    ) {
        return Err(GenerationsError::InvalidInput(format!(
            "minimax video does not support operation {:?}",
            record.operation_type
        )));
    }
    let model = required_video_model(inputs, "minimax")?;
    let first_frame = (record.operation_type == "image_to_video")
        .then(|| first_video_reference_image(inputs))
        .flatten();
    if record.operation_type == "image_to_video" && first_frame.is_none() {
        return Err(GenerationsError::InvalidInput(
            "minimax image_to_video requires a reference image".to_string(),
        ));
    }
    let request = MinimaxVideoGenerationRequest {
        model: model.clone(),
        prompt: inputs.prompt.clone(),
        duration: Some(video_duration_seconds(inputs, 6.0)),
        resolution: inputs.resolution.clone(),
        first_frame_image: first_frame,
        last_frame_image: inputs.reference_image_tail.clone().or_else(|| {
            inputs
                .reference_images
                .iter()
                .filter(|url| !url.trim().is_empty())
                .nth(1)
                .cloned()
        }),
        callback_url: None,
        fast_pretreatment: None,
        prompt_optimizer: None,
    };
    let task = adapter
        .gateway
        .minimax_create_video_generation(&request)
        .await
        .map_err(crate::media_sdk_error)?;
    if let Some(error) = minimax_task_error(&task) {
        return Err(GenerationsError::Provider(error));
    }
    let task_id = task
        .task_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| {
            GenerationsError::Provider("minimax video task response is missing task_id".to_string())
        })?;
    finish_media_task_dispatch(
        record,
        "minimax",
        inputs,
        Some(task_id),
        task.status.as_deref(),
        Vec::new(),
        None,
    )
}

fn minimax_task_error(task: &MinimaxVideoGenerationTask) -> Option<String> {
    let base_resp = task.base_resp.as_ref()?;
    let code = base_resp.status_code?;
    if code == 0 {
        return None;
    }
    Some(format!(
        "minimax video task failed: {} (code {code})",
        base_resp
            .status_msg
            .clone()
            .unwrap_or_else(|| "provider error".to_string())
    ))
}

async fn minimax_video_retrieve_outcome(
    provider: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    task_id: &str,
    task: &MinimaxVideoGenerationTask,
) -> Result<Option<GenerationDispatchOutcome>, GenerationsError> {
    if let Some(error) = minimax_task_error(task) {
        return Ok(Some(failed_outcome(record, &error)));
    }
    match status_from_vendor(task.status.as_deref()) {
        GenerationStatus::Succeeded => {
            let Some(file_id) = task
                .file_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
            else {
                return Ok(Some(failed_outcome(
                    record,
                    "minimax video task succeeded without a file id",
                )));
            };
            let file = provider
                .gateway
                .minimax_retrieve_file(file_id)
                .await
                .map_err(crate::media_sdk_error)?;
            if let Some(base_resp) = file.base_resp.as_ref() {
                if base_resp.status_code.unwrap_or(0) != 0 {
                    return Ok(Some(failed_outcome(
                        record,
                        &format!(
                            "minimax file retrieve failed: {}",
                            base_resp
                                .status_msg
                                .clone()
                                .unwrap_or_else(|| "provider error".to_string())
                        ),
                    )));
                }
            }
            let url = file
                .file
                .as_ref()
                .and_then(|file| {
                    file.get("download_url")
                        .or_else(|| file.get("url"))
                        .or_else(|| file.get("file_url"))
                })
                .map(|url| url.trim())
                .filter(|url| !url.is_empty());
            let Some(url) = url else {
                return Ok(Some(failed_outcome(
                    record,
                    "minimax file retrieve returned no download URL",
                )));
            };
            let usage = GenerationUsage::new("minimax");
            Ok(Some(succeeded_outcome(
                record,
                vec![video_result(record, url)],
                Some(usage),
                Vec::new(),
            )))
        }
        GenerationStatus::Failed => Ok(Some(failed_outcome(
            record,
            &minimax_task_error(task).unwrap_or_else(|| "minimax video task failed".to_string()),
        ))),
        GenerationStatus::Canceled => Ok(Some(canceled_outcome(record))),
        _ => Ok(Some(pending_outcome(record, task_id, Vec::new()))),
    }
}

async fn dispatch_pixverse(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    if record.operation_type != "text_to_video" {
        return Err(GenerationsError::InvalidInput(format!(
            "pixverse video does not support operation {:?}",
            record.operation_type
        )));
    }
    let model = required_video_model(inputs, "pixverse")?;
    let request = PixverseVideoGenerationRequest {
        model: model.clone(),
        prompt: inputs.prompt.clone(),
        duration: video_duration_seconds(inputs, 5.0),
        quality: inputs
            .quality
            .clone()
            .or_else(|| inputs.resolution.clone())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "720p".to_string()),
        aspect_ratio: inputs
            .aspect_ratio
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "16:9".to_string()),
        seed: inputs.seed,
        generate_audio_switch: inputs.audio,
        generate_multi_clip_switch: None,
        webhook_id: None,
    };
    let response = adapter
        .gateway
        .pixverse_create_video_generation(&request)
        .await
        .map_err(crate::media_sdk_error)?;
    let error = pixverse_error(
        response.err_code,
        response.err_msg.as_deref(),
        &response.error,
    );
    if let Some(error) = error.as_ref() {
        return Err(GenerationsError::Provider(error.clone()));
    }
    let resp = response.resp.as_ref();
    let task_id = resp
        .and_then(|resp| resp.video_id.or(resp.id))
        .map(|id| id.to_string())
        .ok_or_else(|| {
            GenerationsError::Provider(
                "pixverse video task response is missing video_id".to_string(),
            )
        })?;
    let status = resp.and_then(|resp| resp.status).map(pixverse_status);
    finish_media_task_dispatch(
        record,
        "pixverse",
        inputs,
        Some(&task_id),
        status,
        pixverse_media(resp),
        None,
    )
}

fn pixverse_status(status: i64) -> &'static str {
    match status {
        1 => "succeeded",
        5 => "running",
        7 | 8 => "failed",
        _ => "queued",
    }
}

fn pixverse_error(
    err_code: Option<i64>,
    err_msg: Option<&str>,
    error: &Option<cloudrouter_open_sdk::models::PixverseErrorDetail>,
) -> Option<String> {
    let code_failed = err_code.is_some_and(|code| code != 0);
    let detail = error.as_ref().and_then(|error| error.message.clone());
    if !code_failed && detail.is_none() {
        return None;
    }
    let mut message = String::from("pixverse video task failed");
    if let Some(detail) = detail.or_else(|| err_msg.map(str::to_string)) {
        if !detail.trim().is_empty() {
            message.push_str(": ");
            message.push_str(detail.trim());
        }
    }
    if let Some(code) = err_code.filter(|code| *code != 0) {
        message.push_str(&format!(" (code {code})"));
    }
    Some(message)
}

fn pixverse_media(
    resp: Option<&cloudrouter_open_sdk::models::PixverseTaskResp>,
) -> Vec<ProviderGeneratedMedia> {
    let Some(resp) = resp else {
        return Vec::new();
    };
    if resp.status != Some(1) {
        return Vec::new();
    }
    url_media(resp.url.clone().into_iter().collect())
}

fn pixverse_outcome(
    record: &GenerationRecord,
    task_id: &str,
    task: &PixverseVideoGenerationTask,
) -> GenerationDispatchOutcome {
    let error = pixverse_error(task.err_code, task.err_msg.as_deref(), &task.error);
    let resp = task.resp.as_ref();
    let status = resp.and_then(|resp| resp.status).map(pixverse_status);
    outcome_from_media_task(
        record,
        "pixverse",
        Some(task_id),
        status.or_else(|| error.as_ref().map(|_| "failed")),
        pixverse_media(resp),
        error,
        None,
    )
}

async fn dispatch_runway(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let model = required_video_model(inputs, "runway")?;
    let duration = Some(video_duration_seconds(inputs, 5.0));
    let accepted = match record.operation_type.as_str() {
        "text_to_video" => {
            let request = RunwayTextToVideoRequest {
                model: model.clone(),
                prompt_text: inputs.prompt.clone(),
                ratio: inputs.aspect_ratio.clone(),
                duration,
                seed: inputs.seed,
                resolution: inputs.resolution.clone(),
                negative_prompt: inputs.negative_prompt.clone(),
                cfg_scale: inputs.cfg_scale,
                audio: inputs.audio,
                output_format: inputs.output_format.clone(),
                ..Default::default()
            };
            adapter.gateway.runway_create_text_to_video(&request).await
        }
        "image_to_video" => {
            let Some(image) = first_video_reference_image(inputs) else {
                return Err(GenerationsError::InvalidInput(
                    "runway image_to_video requires a reference image".to_string(),
                ));
            };
            if inputs
                .reference_image_tail
                .as_deref()
                .is_some_and(|tail| !tail.trim().is_empty())
            {
                return Err(GenerationsError::InvalidInput(
                    "runway image_to_video does not support a last-frame image".to_string(),
                ));
            }
            let request = RunwayImageToVideoRequest {
                model: model.clone(),
                prompt_image: image,
                prompt_text: (!inputs.prompt.trim().is_empty()).then(|| inputs.prompt.clone()),
                ratio: inputs.aspect_ratio.clone(),
                duration,
                seed: inputs.seed,
                resolution: inputs.resolution.clone(),
                negative_prompt: inputs.negative_prompt.clone(),
                cfg_scale: inputs.cfg_scale,
                audio: inputs.audio,
                output_format: inputs.output_format.clone(),
                ..Default::default()
            };
            adapter.gateway.runway_create_image_to_video(&request).await
        }
        other => {
            return Err(GenerationsError::InvalidInput(format!(
                "runway video does not support operation {other:?}"
            )));
        }
    }
    .map_err(crate::media_sdk_error)?;
    finish_media_task_dispatch(
        record,
        "runway",
        inputs,
        Some(accepted.id.as_str()),
        None,
        Vec::new(),
        None,
    )
}

async fn dispatch_xai(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let response = if record.operation_type == "video_extend" {
        let video_url = inputs
            .reference_videos
            .iter()
            .find(|url| !url.trim().is_empty())
            .cloned();
        let Some(video_url) = video_url else {
            return Err(GenerationsError::InvalidInput(
                "xai video_extend requires a reference video".to_string(),
            ));
        };
        let request = XaiVideoExtensionRequest {
            prompt: inputs.prompt.clone(),
            video: XaiVideoInput {
                url: Some(video_url),
                file_id: None,
            },
            model: (!inputs.model.trim().is_empty()).then(|| inputs.model.clone()),
            duration: inputs
                .duration_seconds
                .filter(|value| value.is_finite() && *value > 0.0)
                .map(|value| value.round() as i64),
            ..Default::default()
        };
        adapter.gateway.xai_create_video_extension(&request).await
    } else {
        let first_frame = (record.operation_type == "image_to_video")
            .then(|| first_video_reference_image(inputs))
            .flatten();
        if record.operation_type == "image_to_video" && first_frame.is_none() {
            return Err(GenerationsError::InvalidInput(
                "xai image_to_video requires a reference image".to_string(),
            ));
        }
        if !inputs.reference_videos.is_empty() {
            return Err(GenerationsError::InvalidInput(
                "xai video generation does not accept referenceVideos; use video.extend with a source video instead"
                    .to_string(),
            ));
        }
        let reference_images = if record.operation_type == "image_to_video" {
            let mut references = inputs
                .reference_images
                .iter()
                .filter(|url| !url.trim().is_empty())
                .cloned()
                .collect::<Vec<_>>();
            // The first reference is already sent as `image` (first frame).
            if let Some(first) = first_frame.as_ref() {
                if references.first() == Some(first) {
                    references.remove(0);
                }
            }
            (!references.is_empty()).then_some(references)
        } else {
            None
        };
        let reference_audios = inputs
            .audio_url
            .clone()
            .filter(|url| !url.trim().is_empty())
            .map(|url| vec![url]);
        let request = XaiVideoGenerationRequest {
            prompt: (!inputs.prompt.trim().is_empty()).then(|| inputs.prompt.clone()),
            model: (!inputs.model.trim().is_empty()).then(|| inputs.model.clone()),
            aspect_ratio: inputs.aspect_ratio.clone(),
            resolution: inputs.resolution.clone(),
            duration: inputs
                .duration_seconds
                .filter(|value| value.is_finite() && *value > 0.0)
                .map(|value| value.round() as i64),
            image: first_frame.map(|url| XaiImageUrl {
                url: Some(url),
                ..Default::default()
            }),
            reference_images: reference_images.map(|references| {
                references
                    .into_iter()
                    .map(|url| XaiImageUrl {
                        url: Some(url),
                        ..Default::default()
                    })
                    .collect()
            }),
            reference_audios,
            ..Default::default()
        };
        adapter.gateway.xai_create_video_generation(&request).await
    }
    .map_err(crate::media_sdk_error)?;
    finish_media_task_dispatch(
        record,
        "xai",
        inputs,
        Some(response.request_id.as_str()),
        None,
        Vec::new(),
        None,
    )
}

async fn dispatch_zhipu(
    adapter: &VideoGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let model = required_video_model(inputs, "zhipu")?;
    let image_url = if record.operation_type == "image_to_video" {
        let Some(image) = first_video_reference_image(inputs) else {
            return Err(GenerationsError::InvalidInput(
                "zhipu image_to_video requires a reference image".to_string(),
            ));
        };
        Some(image)
    } else if record.operation_type == "text_to_video" {
        None
    } else {
        return Err(GenerationsError::InvalidInput(format!(
            "zhipu video does not support operation {:?}",
            record.operation_type
        )));
    };
    let request = ZhipuVideoGenerationRequest {
        model: model.clone(),
        prompt: (!inputs.prompt.trim().is_empty()).then(|| inputs.prompt.clone()),
        image_url,
        duration: inputs
            .duration_seconds
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| value.round() as i64),
        size: inputs.size.clone(),
        quality: inputs.quality.clone(),
        watermark_enabled: inputs.watermark,
        with_audio: inputs.audio,
        ..Default::default()
    };
    let task = adapter
        .gateway
        .zhipu_create_video_generation(&request)
        .await
        .map_err(crate::media_sdk_error)?;
    finish_media_task_dispatch(
        record,
        "zhipu",
        inputs,
        task.id.as_deref(),
        task.task_status.as_deref(),
        zhipu_video_media(&task),
        None,
    )
}

fn outcome_from_openai_video(
    record: &GenerationRecord,
    video: &cloudrouter_open_sdk::models::OpenAiVideo,
) -> GenerationDispatchOutcome {
    let status = status_from_openai_video_status(&video.status);
    match status {
        GenerationStatus::Succeeded => {
            let url = video
                .content_url
                .clone()
                .or_else(|| video.url.clone())
                .unwrap_or_default();
            if url.is_empty() {
                return failed_outcome(record, "openai video completed without a media URL");
            }
            let results = vec![video_result(record, &url)];
            let mut usage = GenerationUsage::new("openai");
            usage.model = video.model.clone();
            usage.video_seconds = video.seconds.unwrap_or_default() as f64;
            succeeded_outcome(record, results, Some(usage), Vec::new())
        }
        GenerationStatus::Failed => failed_outcome(record, "openai video generation failed"),
        GenerationStatus::Canceled => canceled_outcome(record),
        _ => {
            let mut running = record.clone();
            running.status = status;
            running.source_job_id = Some(video.id.clone());
            record_outcome(running)
        }
    }
}

fn outcome_from_media_task(
    record: &GenerationRecord,
    vendor: &str,
    task_id: Option<&str>,
    status: Option<&str>,
    media: Vec<ProviderGeneratedMedia>,
    error: Option<String>,
    vendor_model: Option<&str>,
) -> GenerationDispatchOutcome {
    match status_from_vendor(status) {
        GenerationStatus::Succeeded => {
            let results = media
                .iter()
                .filter_map(|entry| entry.url.clone().or_else(|| entry.uri.clone()))
                .map(|url| video_result(record, &url))
                .collect::<Vec<_>>();
            if results.is_empty() {
                return failed_outcome(
                    record,
                    &format!("{vendor} video task finished without media"),
                );
            }
            let mut usage = usage_from_media(
                vendor,
                &GenerationCommandInputs::default(),
                &media,
                MediaUsageKind::Video,
            );
            // The refresh path no longer holds the original command, so the
            // vendor-reported model is the only metering model source here.
            if let Some(model) = vendor_model
                .map(str::trim)
                .filter(|model| !model.is_empty())
            {
                usage.model = Some(model.to_string());
            }
            succeeded_outcome(record, results, Some(usage), Vec::new())
        }
        GenerationStatus::Failed => failed_outcome(
            record,
            &error.unwrap_or_else(|| format!("{vendor} video task failed")),
        ),
        GenerationStatus::Canceled => canceled_outcome(record),
        _ => pending_outcome(record, task_id.unwrap_or_default(), Vec::new()),
    }
}

fn finish_media_task_dispatch(
    record: &GenerationRecord,
    vendor: &str,
    inputs: &GenerationCommandInputs,
    task_id: Option<&str>,
    status: Option<&str>,
    media: Vec<ProviderGeneratedMedia>,
    error: Option<String>,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let Some(task_id) = task_id.filter(|value| !value.trim().is_empty()) else {
        return Err(GenerationsError::Provider(
            "vendor task response is missing task_id".to_string(),
        ));
    };
    match status_from_vendor(status) {
        GenerationStatus::Succeeded => {
            let results = media
                .iter()
                .filter_map(|entry| entry.url.clone().or_else(|| entry.uri.clone()))
                .map(|url| video_result(record, &url))
                .collect::<Vec<_>>();
            if results.is_empty() {
                return Err(GenerationsError::Provider(format!(
                    "{vendor} task succeeded without media"
                )));
            }
            let usage = usage_from_media(vendor, inputs, &media, MediaUsageKind::Video);
            Ok(succeeded_outcome(record, results, Some(usage), Vec::new()))
        }
        GenerationStatus::Failed => Err(GenerationsError::Provider(
            error.unwrap_or_else(|| format!("vendor task {task_id} failed")),
        )),
        GenerationStatus::Canceled => Ok(canceled_outcome(record)),
        _ => Ok(pending_outcome(
            record,
            task_id,
            vec![task_event(record, task_id)],
        )),
    }
}

fn vidu_results(
    record: &GenerationRecord,
    task: &cloudrouter_open_sdk::models::ViduTaskCreationsResponse,
) -> Vec<GenerationResult> {
    task.creations
        .iter()
        .flatten()
        .filter_map(|creation| {
            creation
                .video_url
                .clone()
                .or_else(|| creation.url.clone())
                .or_else(|| creation.uri.clone())
        })
        .map(|url| video_result(record, &url))
        .collect()
}

fn status_from_openai_video_status(status: &str) -> GenerationStatus {
    match status.trim().to_ascii_lowercase().as_str() {
        "completed" | "succeeded" => GenerationStatus::Succeeded,
        "failed" | "error" => GenerationStatus::Failed,
        "canceled" | "cancelled" => GenerationStatus::Canceled,
        _ => status_from_vendor(Some(status)),
    }
}

fn video_result(record: &GenerationRecord, url: &str) -> GenerationResult {
    GenerationResult {
        id: format!("{}:video-{}", record.id, uuid::Uuid::new_v4()),
        generation_id: record.id.clone(),
        result_type: "video".to_string(),
        drive_space_id: None,
        drive_node_id: None,
        drive_uri: None,
        resource_snapshot: Some(MediaResource {
            media_resource_id: None,
            kind: Some("video".to_string()),
            source: Some("generated".to_string()),
            url: Some(url.to_string()),
            public_url: Some(url.to_string()),
            uri: Some(url.to_string()),
            media_type: Some("video".to_string()),
            content_type: Some("video/mp4".to_string()),
            width: None,
            height: None,
            duration_ms: None,
            size_bytes: None,
            checksum_sha256: None,
            metadata: None,            expires_at: None,
        }),
        asset_id: None,
        preview_text: record.prompt_preview.clone(),
        created_at: crate::now_iso(),
    }
}

fn model_or_default(inputs: &GenerationCommandInputs, default: &str) -> String {
    if inputs.model.trim().is_empty() {
        default.to_string()
    } else {
        inputs.model.clone()
    }
}

/// Sora pixel size for a composer ratio + resolution tier.
///
/// Sora's `/v1/videos` surface takes `size` (`1280x720` / `720x1280`, and
/// `1920x1080` / `1080x1920` on the 1080p tier) instead of an aspect ratio, so
/// a ratio-only command would otherwise render at the vendor default.
fn openai_video_size(inputs: &GenerationCommandInputs) -> Option<String> {
    let ratio = inputs
        .aspect_ratio
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let hd = inputs
        .resolution
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
        .map(|value| value == "1080p")
        .unwrap_or(false);
    match (ratio, hd) {
        ("16:9", false) => Some("1280x720".to_string()),
        ("16:9", true) => Some("1920x1080".to_string()),
        ("9:16", false) => Some("720x1280".to_string()),
        ("9:16", true) => Some("1080x1920".to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod video_lifecycle_tests {
    use std::sync::Arc;

    use cloudrouter_open_sdk::models::{
        BytedanceVideoGenerationTask, KlingVideoGenerationTask, OpenAiVideo,
        ProviderGeneratedMedia, ViduCreation, ViduTaskCreationsResponse, ViduTemplateTask,
        VolcengineContentGenerationTaskCreateResponse,
    };
    use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
    use sdkwork_intelligence_generations_service::domain::models::{
        CreateGenerationCommandRequest, GenerationModality, GenerationStatus,
    };
    use sdkwork_intelligence_generations_service::ports::GenerationProvider;

    use crate::gateway::{
        test_support::ScriptedGateway, GeminiVideoAsset, GeminiVideoGenerateResponse,
        GeminiVideoOperation, GeminiVideoOperationResponse, GeminiVideoSample,
    };
    use crate::video::VideoGenerationProviderAdapter;

    const OPERATION_NAME: &str = "models/veo-3.0-generate-001/operations/op-1";

    fn sample_record(
        operation_type: &str,
    ) -> sdkwork_intelligence_generations_service::domain::models::GenerationRecord {
        sdkwork_intelligence_generations_service::domain::models::GenerationRecord {
            conversation_id: None,
            id: "gen-1".to_string(),
            tenant_id: "tenant-1".to_string(),
            organization_id: None,
            user_id: "user-1".to_string(),
            modality: GenerationModality::Video,
            operation_type: operation_type.to_string(),
            source_provider: Some("openai".to_string()),
            source_job_id: None,
            prompt_preview: Some("gen".to_string()),
            status: GenerationStatus::Queued,
            favorite: false,
            result_count: 0,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    fn command(model: &str) -> CreateGenerationCommandRequest {
        CreateGenerationCommandRequest {
            conversation_id: None,
            tenant_id: "tenant-1".to_string(),
            organization_id: None,
            prompt: "a drone shot over rice terraces".to_string(),
            model: Some(model.to_string()),
            input_asset_ids: None,
            parameters: None,
        }
    }

    fn context() -> GenerationsRequestContext {
        GenerationsRequestContext::from_parts(
            "tenant-1".to_string(),
            "user-1".to_string(),
            "trace-1".to_string(),
        )
    }

    fn pending_operation() -> GeminiVideoOperation {
        GeminiVideoOperation {
            name: Some(OPERATION_NAME.to_string()),
            done: false,
            response: None,
            error: None,
        }
    }

    fn finished_operation() -> GeminiVideoOperation {
        GeminiVideoOperation {
            name: Some(OPERATION_NAME.to_string()),
            done: true,
            response: Some(GeminiVideoOperationResponse {
                generate_video_response: Some(GeminiVideoGenerateResponse {
                    generated_samples: Some(vec![GeminiVideoSample {
                        video: Some(GeminiVideoAsset {
                            uri: Some("https://cdn.example/veo.mp4".to_string()),
                            url: None,
                        }),
                        gcs_uri: None,
                        uri: None,
                        url: None,
                    }]),
                    videos: None,
                    rai_media_filtered_reasons: None,
                }),
            }),
            error: None,
        }
    }

    #[tokio::test]
    async fn veo_text_to_video_dispatch_pends_on_operation_name_and_persists_vendor() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.gemini_video_operation.lock().unwrap() = Some(pending_operation());
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let outcome = provider
            .dispatch(
                &sample_record("text_to_video"),
                &command("google/veo-3.0-generate-001"),
                &context(),
            )
            .await
            .expect("veo dispatch succeeds");

        let (model, request) = gateway
            .last_gemini_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("gemini request captured");
        assert_eq!(model, "veo-3.0-generate-001");
        assert_eq!(request.instances.len(), 1);
        assert_eq!(
            request.instances[0].prompt,
            "a drone shot over rice terraces"
        );

        assert_eq!(outcome.record.status, GenerationStatus::Running);
        assert_eq!(
            outcome.record.source_job_id.as_deref(),
            Some(OPERATION_NAME),
            "the full operation name is the polling identifier"
        );
        assert_eq!(
            outcome.record.source_provider.as_deref(),
            Some("nano-banana"),
            "the resolved vendor replaces the adapter default for refresh routing"
        );
    }

    #[tokio::test]
    async fn veo_retrieve_finished_operation_collects_video_urls() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.gemini_video_operation.lock().unwrap() = Some(finished_operation());
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut record = sample_record("text_to_video");
        record.source_provider = Some("nano-banana".to_string());
        record.source_job_id = Some(OPERATION_NAME.to_string());
        let outcome = provider
            .retrieve(&record, &context())
            .await
            .expect("veo retrieve succeeds")
            .expect("veo retrieve produces an outcome");

        assert_eq!(
            gateway
                .last_gemini_video_operation_name
                .lock()
                .unwrap()
                .as_deref(),
            Some(OPERATION_NAME),
            "the stored operation name is polled verbatim"
        );
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(outcome.results.len(), 1);
        let snapshot = outcome.results[0].resource_snapshot.as_ref().unwrap();
        assert_eq!(snapshot.url.as_deref(), Some("https://cdn.example/veo.mp4"));
    }

    #[tokio::test]
    async fn veo_image_to_video_is_rejected_with_guidance() {
        let provider =
            VideoGenerationProviderAdapter::new(Arc::new(ScriptedGateway::default()), "openai");
        let mut command = command("google/veo-3.0-generate-001");
        command.parameters = Some(serde_json::json!({
            "referenceImages": [{ "url": "https://cdn.example/first-frame.png" }]
        }));
        let error = provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect_err("veo image_to_video must fail closed");
        assert!(error.to_string().contains("base64"), "{error}");
    }

    #[tokio::test]
    async fn veo_safety_filtered_operation_fails_with_reason() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.gemini_video_operation.lock().unwrap() = Some(GeminiVideoOperation {
            name: Some(OPERATION_NAME.to_string()),
            done: true,
            response: Some(GeminiVideoOperationResponse {
                generate_video_response: Some(GeminiVideoGenerateResponse {
                    generated_samples: None,
                    videos: None,
                    rai_media_filtered_reasons: Some(vec!["PROHIBITED_CONTENT".to_string()]),
                }),
            }),
            error: None,
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut record = sample_record("text_to_video");
        record.source_provider = Some("nano-banana".to_string());
        record.source_job_id = Some(OPERATION_NAME.to_string());
        let outcome = provider
            .retrieve(&record, &context())
            .await
            .expect("veo retrieve succeeds")
            .expect("veo retrieve produces an outcome");
        assert_eq!(outcome.record.status, GenerationStatus::Failed);
    }

    #[tokio::test]
    async fn avatar_video_rejects_unsupported_vendor_instead_of_degrading() {
        let gateway = Arc::new(ScriptedGateway::default());
        let provider = VideoGenerationProviderAdapter::new(gateway, "openai");
        let command = command("openai/sora-2");
        let error = provider
            .dispatch(&sample_record("avatar_video"), &command, &context())
            .await
            .expect_err("avatar_video on openai must be rejected");
        assert!(error.to_string().contains("avatar_video is not supported"));
    }

    #[tokio::test]
    async fn motion_mimicry_rejects_unsupported_vendor_instead_of_degrading() {
        let gateway = Arc::new(ScriptedGateway::default());
        let provider = VideoGenerationProviderAdapter::new(gateway, "openai");
        let command = command("volcengine/doubao-seedance-1-0");
        let error = provider
            .dispatch(&sample_record("motion_mimicry"), &command, &context())
            .await
            .expect_err("motion_mimicry on volcengine must be rejected");
        assert!(error
            .to_string()
            .contains("motion_mimicry is not supported"));
    }

    #[tokio::test]
    async fn kling_avatar_video_pends_and_maps_tts_voice_mode() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.kling_avatar_create_task.lock().unwrap() = Some(KlingVideoGenerationTask {
            task_id: Some("kling-avatar-1".to_string()),
            state: Some("submitted".to_string()),
            ..Default::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("kling/kling-ai-avatar-v2");
        command.parameters = Some(serde_json::json!({
            "referenceImages": [{ "url": "https://cdn.example/presenter.jpg" }],
            "audioText": "澶у濂?娆㈣繋鏀剁湅鏈湡鑺傜洰",
            "voiceId": "zh-female-1"
        }));
        let outcome = provider
            .dispatch(&sample_record("avatar_video"), &command, &context())
            .await
            .expect("kling avatar dispatch pends");
        assert_eq!(outcome.record.status, GenerationStatus::Running);
        assert_eq!(outcome.record.source_provider.as_deref(), Some("kling"));
        assert_eq!(
            outcome.record.source_job_id.as_deref(),
            Some("kling-avatar-1")
        );
        let request = gateway
            .last_kling_avatar_request
            .lock()
            .unwrap()
            .clone()
            .expect("kling avatar request captured");
        assert_eq!(request.human_image, "https://cdn.example/presenter.jpg");
        assert_eq!(request.voice_mode.as_deref(), Some("tts"));
        assert_eq!(
            request.text.as_deref(),
            Some("澶у濂?娆㈣繋鏀剁湅鏈湡鑺傜洰")
        );
        assert_eq!(request.audio_url, None);
        assert_eq!(request.voice_id.as_deref(), Some("zh-female-1"));
    }

    #[tokio::test]
    async fn kling_avatar_video_requires_audio_or_text() {
        let gateway = Arc::new(ScriptedGateway::default());
        let provider = VideoGenerationProviderAdapter::new(gateway, "openai");
        let mut command = command("kling/kling-ai-avatar-v2");
        command.prompt = String::new();
        command.parameters = Some(serde_json::json!({
            "referenceImages": [{ "url": "https://cdn.example/presenter.jpg" }]
        }));
        let error = provider
            .dispatch(&sample_record("avatar_video"), &command, &context())
            .await
            .expect_err("avatar without audio must be rejected");
        assert!(error.to_string().contains("audioUrl"), "actual: {error}");
    }

    #[tokio::test]
    async fn kling_motion_control_maps_image_and_reference_video() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.kling_motion_control_create_task.lock().unwrap() =
            Some(KlingVideoGenerationTask {
                task_id: Some("kling-motion-1".to_string()),
                state: Some("submitted".to_string()),
                ..Default::default()
            });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("kling/kling-v3");
        command.parameters = Some(serde_json::json!({
            "referenceImages": [{ "url": "https://cdn.example/character.jpg" }],
            "referenceVideos": [{ "url": "https://cdn.example/performance.mp4" }]
        }));
        let outcome = provider
            .dispatch(&sample_record("motion_mimicry"), &command, &context())
            .await
            .expect("kling motion control dispatch pends");
        assert_eq!(outcome.record.status, GenerationStatus::Running);
        assert_eq!(
            outcome.record.source_job_id.as_deref(),
            Some("kling-motion-1")
        );
        let request = gateway
            .last_kling_motion_control_request
            .lock()
            .unwrap()
            .clone()
            .expect("kling motion control request captured");
        assert_eq!(request.image, "https://cdn.example/character.jpg");
        assert_eq!(request.video, "https://cdn.example/performance.mp4");
        assert_eq!(request.model_name.as_deref(), Some("kling-v3"));
    }

    /// Kling avatar driven by a `reference_audio` upload.
    ///
    /// The creative composer marks the uploaded voice track
    /// `role: "reference_audio"`; the adapter must turn that into the vendor's
    /// audio-driven voice mode (an `audioUrl` with no TTS text). The legacy
    /// flat-list tests above only cover the TTS text path, so a regression in
    /// role extraction would have silently dropped the driving audio and
    /// submitted a characterless TTS request instead.
    #[tokio::test]
    async fn role_tagged_reference_audio_drives_kling_avatar_audio_voice_mode() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.kling_avatar_create_task.lock().unwrap() = Some(KlingVideoGenerationTask {
            task_id: Some("kling-avatar-role-1".to_string()),
            state: Some("submitted".to_string()),
            ..Default::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("kling/kling-ai-avatar-v2");
        command.parameters = Some(serde_json::json!({
            "referenceAssets": [
                { "role": "first_frame", "kind": "image", "url": "https://cdn.example/presenter.jpg" },
                { "role": "reference_audio", "kind": "audio", "url": "https://cdn.example/voice.mp3" }
            ]
        }));
        provider
            .dispatch(&sample_record("avatar_video"), &command, &context())
            .await
            .expect("role-driven kling avatar dispatch pends");

        let request = gateway
            .last_kling_avatar_request
            .lock()
            .unwrap()
            .clone()
            .expect("kling avatar request captured");
        assert_eq!(
            request.human_image, "https://cdn.example/presenter.jpg",
            "the first_frame role is the avatar's character image"
        );
        assert_eq!(
            request.audio_url.as_deref(),
            Some("https://cdn.example/voice.mp3"),
            "the reference_audio role is the driving audio"
        );
        assert_eq!(
            request.voice_mode.as_deref(),
            Some("audio"),
            "driving audio selects the audio voice mode, not TTS"
        );
        assert_eq!(
            request.text, None,
            "an audio-driven avatar must not also send TTS text"
        );
    }

    /// Kling motion control driven entirely by role-tagged uploads.
    ///
    /// `first_frame` becomes the character image and `reference_video` the
    /// performance reference. Forwarding the flat lists only worked when the
    /// caller happened to spell both arrays; the composer's role tags are the
    /// actual source of truth.
    #[tokio::test]
    async fn role_tagged_assets_drive_kling_motion_control() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.kling_motion_control_create_task.lock().unwrap() =
            Some(KlingVideoGenerationTask {
                task_id: Some("kling-motion-role-1".to_string()),
                state: Some("submitted".to_string()),
                ..Default::default()
            });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("kuaishou/kling-v3");
        command.parameters = Some(serde_json::json!({
            "referenceAssets": [
                { "role": "first_frame", "kind": "image", "url": "https://cdn.example/character.jpg" },
                { "role": "reference_video", "kind": "video", "url": "https://cdn.example/performance.mp4" }
            ]
        }));
        provider
            .dispatch(&sample_record("motion_mimicry"), &command, &context())
            .await
            .expect("role-driven kling motion dispatch pends");

        let request = gateway
            .last_kling_motion_control_request
            .lock()
            .unwrap()
            .clone()
            .expect("kling motion control request captured");
        assert_eq!(request.image, "https://cdn.example/character.jpg");
        assert_eq!(
            request.video, "https://cdn.example/performance.mp4",
            "the reference_video role is the motion reference"
        );
        assert_eq!(
            request.model_name.as_deref(),
            Some("kling-v3"),
            "the vendor prefix is stripped before the model reaches the vendor"
        );
    }

    /// Vidu motion sync driven by role-tagged uploads.
    #[tokio::test]
    async fn role_tagged_assets_drive_vidu_motion_sync() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.vidu_template_create_task.lock().unwrap() = Some(ViduTemplateTask {
            task_id: Some("vidu-motion-role-1".to_string()),
            state: Some("created".to_string()),
            ..Default::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("vidu/motion_control_2.5");
        command.parameters = Some(serde_json::json!({
            "referenceAssets": [
                { "role": "first_frame", "kind": "image", "url": "https://cdn.example/person.png" },
                { "role": "reference_video", "kind": "video", "url": "https://cdn.example/dance.mp4" }
            ]
        }));
        provider
            .dispatch(&sample_record("motion_mimicry"), &command, &context())
            .await
            .expect("role-driven vidu motion dispatch pends");

        let request = gateway
            .last_vidu_template_request
            .lock()
            .unwrap()
            .clone()
            .expect("vidu template request captured");
        assert_eq!(
            request.images,
            vec!["https://cdn.example/person.png".to_string()]
        );
        assert_eq!(
            request.video_urls.as_deref(),
            Some(["https://cdn.example/dance.mp4".to_string()].as_slice()),
            "the reference_video role is the motion reference"
        );
    }

    #[tokio::test]
    async fn vidu_motion_sync_maps_template_images_and_videos() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.vidu_template_create_task.lock().unwrap() = Some(ViduTemplateTask {
            task_id: Some("vidu-motion-1".to_string()),
            state: Some("created".to_string()),
            ..Default::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("vidu/motion_control_2.5");
        command.parameters = Some(serde_json::json!({
            "referenceImages": [{ "url": "https://cdn.example/person.png" }],
            "referenceVideos": [{ "url": "https://cdn.example/dance.mp4" }],
            "aspectRatio": "16:9",
            "seed": 11,
            "watermark": true
        }));
        let outcome = provider
            .dispatch(&sample_record("motion_mimicry"), &command, &context())
            .await
            .expect("vidu motion sync dispatch pends");
        assert_eq!(outcome.record.status, GenerationStatus::Running);
        assert_eq!(outcome.record.source_provider.as_deref(), Some("vidu"));
        assert_eq!(
            outcome.record.source_job_id.as_deref(),
            Some("vidu-motion-1")
        );
        let request = gateway
            .last_vidu_template_request
            .lock()
            .unwrap()
            .clone()
            .expect("vidu template request captured");
        assert_eq!(request.template, "motion_control_2.5");
        assert_eq!(request.prompt.as_deref(), Some(command.prompt.as_str()));
        assert_eq!(request.aspect_ratio.as_deref(), Some("16:9"));
        assert_eq!(request.seed, Some(11));
        assert_eq!(request.watermark, Some(true));
        assert_eq!(request.images, vec!["https://cdn.example/person.png"]);
        assert_eq!(
            request.video_urls.as_deref(),
            Some(
                ["https://cdn.example/dance.mp4"]
                    .map(str::to_string)
                    .as_slice()
            )
        );
    }

    #[tokio::test]
    async fn motion_mimicry_requires_reference_video() {
        let gateway = Arc::new(ScriptedGateway::default());
        let provider = VideoGenerationProviderAdapter::new(gateway, "openai");
        let mut command = command("vidu/motion_control_2");
        command.parameters = Some(serde_json::json!({
            "referenceImages": [{ "url": "https://cdn.example/person.png" }]
        }));
        let error = provider
            .dispatch(&sample_record("motion_mimicry"), &command, &context())
            .await
            .expect_err("motion mimicry without a driving video must be rejected");
        assert!(error.to_string().contains("motion reference video"));
    }

    #[tokio::test]
    async fn kling_video_task_lifecycle_pends_then_collects_media() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.kling_video_create_task.lock().unwrap() = Some(KlingVideoGenerationTask {
            task_id: Some("kling-task-7".to_string()),
            state: Some("submitted".to_string()),
            ..Default::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut kling_command = command("kling/kling-v2-master");
        kling_command.parameters = Some(serde_json::json!({
            "generationConfig": { "durationSeconds": 8 }
        }));
        let created = provider
            .dispatch(&sample_record("text_to_video"), &kling_command, &context())
            .await
            .expect("kling dispatch pends");
        assert_eq!(created.record.status, GenerationStatus::Running);
        assert_eq!(
            created.record.source_job_id.as_deref(),
            Some("kling-task-7")
        );
        assert_eq!(
            created.record.source_provider.as_deref(),
            Some("kling"),
            "the resolved vendor replaces the adapter default for refresh routing"
        );
        let request = gateway
            .last_kling_video_create_request
            .lock()
            .unwrap()
            .clone()
            .expect("kling request captured");
        assert_eq!(request.prompt, "a drone shot over rice terraces");
        assert_eq!(request.duration, Some(8));

        *gateway.kling_video_retrieve_task.lock().unwrap() = Some(KlingVideoGenerationTask {
            task_id: Some("kling-task-7".to_string()),
            state: Some("succeed".to_string()),
            videos: Some(vec![ProviderGeneratedMedia {
                url: Some("https://cdn.example/kling-final.mp4".to_string()),
                ..Default::default()
            }]),
            ..Default::default()
        });
        let outcome = provider
            .retrieve(&created.record, &context())
            .await
            .expect("kling retrieve succeeds")
            .expect("kling retrieve produces an outcome");
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(outcome.results.len(), 1);
        assert_eq!(
            outcome.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("https://cdn.example/kling-final.mp4")
        );
    }

    #[tokio::test]
    async fn openai_video_task_lifecycle_pends_then_collects_media() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.openai_video_create.lock().unwrap() = Some(OpenAiVideo {
            id: "video-42".to_string(),
            status: "queued".to_string(),
            model: Some("sora-2".to_string()),
            seconds: Some(8),
            content_url: None,
            url: None,
            ..Default::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let created = provider
            .dispatch(
                &sample_record("text_to_video"),
                &command("openai/sora-2"),
                &context(),
            )
            .await
            .expect("openai video dispatch pends");
        assert_eq!(
            created.record.status,
            GenerationStatus::Queued,
            "the vendor 'queued' status maps onto the generation status verbatim"
        );
        assert_eq!(created.record.source_job_id.as_deref(), Some("video-42"));

        *gateway.openai_video_retrieve.lock().unwrap() = Some(OpenAiVideo {
            id: "video-42".to_string(),
            status: "completed".to_string(),
            model: Some("sora-2".to_string()),
            seconds: Some(8),
            content_url: Some("https://cdn.example/sora-final.mp4".to_string()),
            url: None,
            ..Default::default()
        });
        let outcome = provider
            .retrieve(&created.record, &context())
            .await
            .expect("openai video retrieve succeeds")
            .expect("openai video retrieve produces an outcome");
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(outcome.results.len(), 1);
        assert_eq!(
            outcome.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("https://cdn.example/sora-final.mp4")
        );
    }

    #[test]
    fn veo_parameters_serialize_camel_case_wire_names() {
        // The Gemini native face reads `aspectRatio` / `personGeneration` /
        // `durationSeconds`; snake_case keys are silently ignored upstream,
        // which used to drop the requested aspect ratio.
        let request = crate::gateway::GeminiVideoGenerationRequest {
            instances: vec![crate::gateway::GeminiVideoInstance {
                prompt: "a drone shot".to_string(),
                image: None,
            }],
            parameters: Some(crate::gateway::GeminiVideoParameters {
                aspect_ratio: Some("9:16".to_string()),
                duration_seconds: Some(8),
                person_generation: Some("allow_adult".to_string()),
            }),
        };
        let payload = serde_json::to_value(&request).expect("request serializes");
        let parameters = payload
            .get("parameters")
            .and_then(serde_json::Value::as_object)
            .expect("parameters object");
        assert!(parameters.contains_key("aspectRatio"));
        assert!(parameters.contains_key("personGeneration"));
        assert!(parameters.contains_key("durationSeconds"));
        assert!(
            !parameters.contains_key("aspect_ratio"),
            "snake_case keys must not reach the wire"
        );
    }

    #[tokio::test]
    async fn volcengine_forwards_render_knobs_as_top_level_fields() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.volcengine_video_task.lock().unwrap() =
            Some(VolcengineContentGenerationTaskCreateResponse {
                id: Some("seedance-task-2".to_string()),
                ..VolcengineContentGenerationTaskCreateResponse::default()
            });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("volcengine/doubao-seedance-2-0-260128");
        command.parameters = Some(serde_json::json!({
            "vendor": "volcengine",
            "seed": 42,
            "watermark": true,
            "generationConfig": {
                "resolution": "1080P",
                "aspectRatio": "16:9",
                "durationSeconds": 4
            }
        }));
        provider
            .dispatch(&sample_record("text_to_video"), &command, &context())
            .await
            .expect("seedance dispatch succeeds");

        let request = gateway
            .last_volcengine_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("seedance request captured");
        // The PC spells resolution "1080P"; the vendor contract and the
        // pricing catalog spell it "1080p" 鈥?the adapter normalizes.
        assert_eq!(request["resolution"], serde_json::json!("1080p"));
        assert_eq!(request["ratio"], serde_json::json!("16:9"));
        assert_eq!(request["duration"], serde_json::json!(4));
        assert_eq!(request["seed"], serde_json::json!(42));
        assert_eq!(request["watermark"], serde_json::json!(true));
    }

    #[tokio::test]
    async fn volcengine_forwards_every_reference_image_as_a_content_part() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.volcengine_video_task.lock().unwrap() =
            Some(VolcengineContentGenerationTaskCreateResponse {
                id: Some("seedance-task-1".to_string()),
                ..VolcengineContentGenerationTaskCreateResponse::default()
            });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("volcengine/doubao-seedance-1-0-lite-i2v-250428");
        command.parameters = Some(serde_json::json!({
            "vendor": "volcengine",
            "referenceImages": [
                { "url": "https://cdn.example/ref-1.png" },
                { "url": "https://cdn.example/ref-2.png" }
            ]
        }));
        let outcome = provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect("seedance dispatch succeeds");

        let request = gateway
            .last_volcengine_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("seedance request captured");
        let image_parts: Vec<&str> = request["content"]
            .as_array()
            .expect("content array")
            .iter()
            .filter(|part| part["type"] == "image_url")
            .filter_map(|part| part["image_url"]["url"].as_str())
            .collect();
        assert_eq!(
            image_parts,
            vec![
                "https://cdn.example/ref-1.png",
                "https://cdn.example/ref-2.png"
            ],
            "every reference image becomes a content part"
        );
        // Render knobs must reach the vendor body as top-level fields so the
        // vendor honors them and the gateway prices the requested tier.
        assert_eq!(
            request["resolution"],
            serde_json::json!(null),
            "no resolution declared"
        );
        assert_eq!(request.get("ratio"), None, "no ratio declared");
        assert_eq!(request.get("duration"), None, "no duration declared");
        let text_parts = request["content"]
            .as_array()
            .expect("content array")
            .iter()
            .filter(|part| part["type"] == "text")
            .count();
        assert_eq!(text_parts, 1, "the prompt rides exactly one text part");
        assert_eq!(outcome.record.status, GenerationStatus::Running);
        assert_eq!(
            outcome.record.source_job_id.as_deref(),
            Some("seedance-task-1")
        );
    }

    #[tokio::test]
    async fn an_unimplemented_multi_shot_surface_fails_honestly() {
        // No wired video adapter implements a multi-shot surface. A command
        // that asks for one must fail with guidance instead of silently
        // degrading into plain text-to-video (which would bill the caller for a
        // different render than the one requested).
        let gateway = Arc::new(ScriptedGateway::default());
        let provider = VideoGenerationProviderAdapter::new(gateway, "openai");

        let mut command = command("vidu/viduq3-pro");
        command.parameters = Some(serde_json::json!({
            "vendor": "vidu",
            "generationMode": "multi_shot"
        }));
        let error = provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect_err("an unimplemented surface must not dispatch");
        assert!(
            error.to_string().contains("multi_shot"),
            "the error must name the unsupported mode: {error}"
        );
    }

    #[tokio::test]
    async fn non_openai_video_extend_is_rejected_instead_of_creating_another_video() {
        let gateway = Arc::new(ScriptedGateway::default());
        let provider = VideoGenerationProviderAdapter::new(gateway, "openai");
        for vendor in ["kling", "vidu", "volcengine"] {
            let mut command = command(&format!("{vendor}/catalog-model"));
            command.parameters = Some(serde_json::json!({
                "vendor": vendor,
                "referenceVideos": [{ "url": "https://cdn.example/source.mp4" }]
            }));
            let error = provider
                .dispatch(&sample_record("video_extend"), &command, &context())
                .await
                .expect_err("only OpenAI exposes the video extension surface");
            assert!(
                error.to_string().contains("video_extend")
                    && error.to_string().contains("not supported"),
                "{vendor} must reject video_extend explicitly: {error}"
            );
        }
    }

    #[tokio::test]
    async fn openai_video_extend_forwards_the_source_video_and_seconds() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.openai_video_create.lock().unwrap() = Some(OpenAiVideo {
            id: "video-extend-1".to_string(),
            status: "queued".to_string(),
            ..Default::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut command = command("openai/sora-2");
        let prompt = command.prompt.clone();
        command.parameters = Some(serde_json::json!({
            "vendor": "openai",
            "referenceVideos": [{ "url": "https://cdn.example/source.mp4" }],
            "generationConfig": { "durationSeconds": 8 }
        }));
        provider
            .dispatch(&sample_record("video_extend"), &command, &context())
            .await
            .expect("OpenAI video extension dispatch succeeds");

        let request = gateway
            .last_openai_video_extend_request
            .lock()
            .unwrap()
            .clone()
            .expect("OpenAI video extension request captured");
        assert_eq!(request.video, "https://cdn.example/source.mp4");
        assert_eq!(request.seconds, "8");
        assert_eq!(request.prompt, prompt);
    }

    #[tokio::test]
    async fn vidu_text_to_video_forwards_supported_controls() {
        let gateway = Arc::new(ScriptedGateway::default());
        let mut task = cloudrouter_open_sdk::models::ViduVideoGenerationTask::default();
        task.task_id = Some("vidu-text-task".to_string());
        *gateway.vidu_video_task.lock().unwrap() = Some(task);
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut command = command("vidu/viduq3-pro");
        command.parameters = Some(serde_json::json!({
            "vendor": "vidu",
            "seed": 7,
            "audio": true,
            "watermark": true,
            "generationConfig": {
                "durationSeconds": 8,
                "aspectRatio": "16:9",
                "resolution": "1080p"
            }
        }));
        provider
            .dispatch(&sample_record("text_to_video"), &command, &context())
            .await
            .expect("Vidu text-to-video dispatch succeeds");

        let (surface, request) = gateway
            .last_vidu_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("Vidu text-to-video request captured");
        assert_eq!(surface, "text2video");
        assert_eq!(request["model"], "viduq3-pro");
        assert_eq!(request["duration"], 8);
        assert_eq!(request["aspect_ratio"], "16:9");
        assert_eq!(request["resolution"], "1080p");
        assert_eq!(request["seed"], 7);
        assert_eq!(request["audio"], true);
        assert_eq!(request["watermark"], true);
    }

    #[tokio::test]
    async fn vidu_image_to_video_forwards_images_and_render_controls() {
        let gateway = Arc::new(ScriptedGateway::default());
        let mut task = cloudrouter_open_sdk::models::ViduVideoGenerationTask::default();
        task.task_id = Some("vidu-image-task".to_string());
        *gateway.vidu_video_task.lock().unwrap() = Some(task);
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut command = command("vidu/viduq3-pro");
        command.parameters = Some(serde_json::json!({
            "vendor": "vidu",
            "generationMode": "image_to_video",
            "referenceImages": [{ "url": "https://cdn.example/start.png" }],
            "seed": 9,
            "audio": false,
            "watermark": true,
            "generationConfig": {
                "durationSeconds": 6,
                "resolution": "720p"
            }
        }));
        provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect("Vidu image-to-video dispatch succeeds");

        let (surface, request) = gateway
            .last_vidu_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("Vidu image-to-video request captured");
        assert_eq!(surface, "img2video");
        assert_eq!(
            request["images"],
            serde_json::json!(["https://cdn.example/start.png"])
        );
        assert_eq!(request["duration"], 6);
        assert_eq!(request["resolution"], "720p");
        assert_eq!(request["seed"], 9);
        assert_eq!(request["audio"], false);
        assert_eq!(request["watermark"], true);
    }

    #[tokio::test]
    async fn video_watermark_is_rejected_by_vendors_without_the_control() {
        for (vendor, model) in [
            ("openai", "openai/sora-2"),
            ("kuaishou", "kuaishou/kling-v3"),
        ] {
            let gateway = Arc::new(ScriptedGateway::default());
            let provider = VideoGenerationProviderAdapter::new(gateway, "openai");
            let mut command = command(model);
            command.parameters = Some(serde_json::json!({
                "vendor": vendor,
                "watermark": true
            }));
            let error = provider
                .dispatch(&sample_record("text_to_video"), &command, &context())
                .await
                .expect_err("vendor without watermark must reject it");
            assert!(
                error.to_string().contains("does not support watermark"),
                "{vendor} must fail closed instead of dropping watermark: {error}"
            );
        }
    }

    #[tokio::test]
    async fn role_tagged_reference_assets_reach_the_seedance_frame_roles() {
        // End-to-end through the adapter: the composer's role-tagged
        // `referenceAssets` (not a flat image list) must produce the vendor's
        // `first_frame` / `last_frame` content parts. Previously the roles were
        // ignored, so a first/last-frame command degraded to a plain prompt.
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.bytedance_video_task.lock().unwrap() = Some(BytedanceVideoGenerationTask {
            id: Some("seedance-task-frames".to_string()),
            ..BytedanceVideoGenerationTask::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("bytedance/doubao-seedance-2-0-260128");
        command.parameters = Some(serde_json::json!({
            "vendor": "bytedance",
            // The composer's own spelling, translated by the adapter.
            "generationMode": "first_last_frame",
            // The composer can list a tail before its first frame; content
            // role order must still follow the semantic start/end roles.
            "referenceAssets": [
                { "role": "last_frame", "kind": "image", "url": "https://cdn.example/last.png" },
                { "role": "first_frame", "kind": "image", "url": "https://cdn.example/first.png" },
                { "role": "audio", "kind": "audio", "url": "https://cdn.example/narration.mp3" }
            ]
        }));
        provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect("seedance first/last frame dispatch succeeds");

        let request = gateway
            .last_bytedance_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("seedance request captured");
        let content = request["content"].as_array().expect("content array");
        let frames: Vec<(&str, &str)> = content
            .iter()
            .filter(|part| part["type"] == "image_url")
            .filter_map(|part| Some((part["role"].as_str()?, part["image_url"]["url"].as_str()?)))
            .collect();
        assert_eq!(
            frames,
            vec![
                ("first_frame", "https://cdn.example/first.png"),
                ("last_frame", "https://cdn.example/last.png"),
            ],
            "role-tagged assets must become first_frame/last_frame parts"
        );
        let audio: Vec<&str> = content
            .iter()
            .filter(|part| part["type"] == "audio_url")
            .filter_map(|part| part["audio_url"]["url"].as_str())
            .collect();
        assert_eq!(
            audio,
            vec!["https://cdn.example/narration.mp3"],
            "reference_audio must become an audio_url content part"
        );
    }

    #[tokio::test]
    async fn role_tagged_reference_videos_reach_the_seedance_content_parts() {
        // Omni-reference submits carry a motion video; the adapter must forward
        // it as a `video_url` content part instead of dropping it.
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.bytedance_video_task.lock().unwrap() = Some(BytedanceVideoGenerationTask {
            id: Some("seedance-task-omni".to_string()),
            ..BytedanceVideoGenerationTask::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("bytedance/doubao-seedance-2-0-260128");
        command.parameters = Some(serde_json::json!({
            "vendor": "bytedance",
            "generationMode": "omni_reference",
            "referenceAssets": [
                { "role": "reference_image", "kind": "image", "url": "https://cdn.example/subject.png" },
                { "role": "reference_video", "kind": "video", "url": "https://cdn.example/motion.mp4" }
            ]
        }));
        provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect("seedance omni reference dispatch succeeds");

        let request = gateway
            .last_bytedance_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("seedance request captured");
        let content = request["content"].as_array().expect("content array");
        let videos: Vec<&str> = content
            .iter()
            .filter(|part| part["type"] == "video_url")
            .filter_map(|part| part["video_url"]["url"].as_str())
            .collect();
        assert_eq!(
            videos,
            vec!["https://cdn.example/motion.mp4"],
            "a reference_video asset must become a video_url content part"
        );
    }

    #[tokio::test]
    async fn role_tagged_last_frame_reaches_the_kling_image_tail() {
        // Kling's first/last-frame surface is `image` + `image_tail`; the
        // composer's `last_frame` role must land in `image_tail`.
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.kling_video_create_task.lock().unwrap() = Some(KlingVideoGenerationTask {
            task_id: Some("kling-task-frames".to_string()),
            state: Some("submitted".to_string()),
            ..Default::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("kuaishou/kling-v3");
        command.parameters = Some(serde_json::json!({
            "vendor": "kuaishou",
            "generationMode": "first_last_frame",
            // Deliberately list the tail first: the role, not the array
            // position, decides which image is the Kling start frame.
            "referenceAssets": [
                { "role": "last_frame", "kind": "image", "url": "https://cdn.example/last.png" },
                { "role": "first_frame", "kind": "image", "url": "https://cdn.example/first.png" }
            ]
        }));
        provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect("kling first/last frame dispatch succeeds");

        let request = gateway
            .last_kling_video_create_request
            .lock()
            .unwrap()
            .clone()
            .expect("kling request captured");
        assert_eq!(
            request.image.as_deref(),
            Some("https://cdn.example/first.png"),
            "the first frame rides `image`"
        );
        assert_eq!(
            request.image_tail.as_deref(),
            Some("https://cdn.example/last.png"),
            "the last frame rides `image_tail`"
        );
    }

    #[tokio::test]
    async fn openai_video_maps_ratio_and_resolution_to_pixel_size() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.openai_video_create.lock().unwrap() = Some(OpenAiVideo {
            id: "video-size".to_string(),
            status: "queued".to_string(),
            ..Default::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("openai/sora-2-pro");
        command.parameters = Some(serde_json::json!({
            "vendor": "openai",
            "generationConfig": { "aspectRatio": "16:9", "resolution": "1080p", "durationSeconds": 8 }
        }));
        provider
            .dispatch(&sample_record("text_to_video"), &command, &context())
            .await
            .expect("sora dispatch succeeds");

        let request = gateway
            .last_openai_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("sora request captured");
        assert_eq!(request.size.as_deref(), Some("1920x1080"));
        assert_eq!(request.seconds.as_deref(), Some("8"));
    }

    #[tokio::test]
    async fn video_audio_choice_reaches_the_vendor_body() {
        // Seedance: `generate_audio` on the content-generation body.
        let seedance_gateway = Arc::new(ScriptedGateway::default());
        *seedance_gateway.bytedance_video_task.lock().unwrap() =
            Some(BytedanceVideoGenerationTask {
                id: Some("seedance-audio-task".to_string()),
                ..BytedanceVideoGenerationTask::default()
            });
        let seedance = VideoGenerationProviderAdapter::new(seedance_gateway.clone(), "openai");
        let mut seedance_command = command("bytedance/doubao-seedance-2-0-260128");
        seedance_command.parameters = Some(serde_json::json!({
            "vendor": "bytedance",
            "generationConfig": { "audio": false, "resolution": "720p", "durationSeconds": 4 }
        }));
        seedance
            .dispatch(
                &sample_record("text_to_video"),
                &seedance_command,
                &context(),
            )
            .await
            .expect("seedance dispatch succeeds");
        let body = seedance_gateway
            .last_bytedance_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("seedance request captured");
        assert_eq!(body["generate_audio"], serde_json::json!(false));

        // Vidu: the `audio` flag on its reference surface.
        let vidu_gateway = Arc::new(ScriptedGateway::default());
        let mut task = cloudrouter_open_sdk::models::ViduVideoGenerationTask::default();
        task.task_id = Some("vidu-audio-task".to_string());
        *vidu_gateway.vidu_video_task.lock().unwrap() = Some(task);
        let vidu = VideoGenerationProviderAdapter::new(vidu_gateway.clone(), "openai");
        let mut vidu_command = command("vidu/viduq3");
        vidu_command.parameters = Some(serde_json::json!({
            "vendor": "vidu",
            "generationMode": "reference_to_video",
            "referenceImages": [{ "url": "https://cdn.example/character.png" }],
            "generationConfig": { "audio": true, "durationSeconds": 5 }
        }));
        vidu.dispatch(&sample_record("image_to_video"), &vidu_command, &context())
            .await
            .expect("vidu dispatch succeeds");
        let (_, request) = vidu_gateway
            .last_vidu_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("vidu request captured");
        assert_eq!(request["audio"], serde_json::json!(true));
    }

    #[tokio::test]
    async fn volcengine_start_end_frame_marks_first_and_last_frame() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.bytedance_video_task.lock().unwrap() = Some(BytedanceVideoGenerationTask {
            id: Some("seedance-task-2".to_string()),
            ..BytedanceVideoGenerationTask::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("bytedance/doubao-seedance-2-5-260623");
        command.parameters = Some(serde_json::json!({
            "vendor": "bytedance",
            "generationMode": "start_end_frame",
            "referenceImages": [
                { "url": "https://cdn.example/first.png" },
                { "url": "https://cdn.example/last.png" }
            ],
            "generationConfig": { "resolution": "1080p", "aspectRatio": "16:9", "durationSeconds": 8 }
        }));
        provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect("seedance first/last frame dispatch succeeds");

        let request = gateway
            .last_bytedance_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("seedance request captured");
        let parts: Vec<(String, String)> = request["content"]
            .as_array()
            .expect("content array")
            .iter()
            .filter(|part| part["type"] == "image_url")
            .map(|part| {
                (
                    part["image_url"]["url"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    part["role"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect();
        assert_eq!(
            parts,
            vec![
                (
                    "https://cdn.example/first.png".to_string(),
                    "first_frame".to_string()
                ),
                (
                    "https://cdn.example/last.png".to_string(),
                    "last_frame".to_string()
                ),
            ],
            "first and last frames carry their catalog roles"
        );
    }

    #[tokio::test]
    async fn volcengine_reference_to_video_marks_reference_images() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.bytedance_video_task.lock().unwrap() = Some(BytedanceVideoGenerationTask {
            id: Some("seedance-task-3".to_string()),
            ..BytedanceVideoGenerationTask::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("bytedance/doubao-seedance-2-0-fast-260128");
        command.parameters = Some(serde_json::json!({
            "vendor": "bytedance",
            "generationMode": "reference_to_video",
            "referenceImages": [
                { "url": "https://cdn.example/ref-1.png" },
                { "url": "https://cdn.example/ref-2.png" },
                { "url": "https://cdn.example/ref-3.png" }
            ]
        }));
        provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect("seedance reference dispatch succeeds");

        let request = gateway
            .last_bytedance_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("seedance request captured");
        let roles: Vec<&str> = request["content"]
            .as_array()
            .expect("content array")
            .iter()
            .filter(|part| part["type"] == "image_url")
            .filter_map(|part| part["role"].as_str())
            .collect();
        assert_eq!(
            roles,
            vec!["reference_image", "reference_image", "reference_image"]
        );
    }

    #[tokio::test]
    async fn kling_text_to_video_forwards_mode_sampling_duration_and_negative_prompt() {
        let gateway = Arc::new(ScriptedGateway::default());
        let mut task = KlingVideoGenerationTask::default();
        task.task_id = Some("kling-param-task".to_string());
        task.state = Some("submitted".to_string());
        *gateway.kling_video_create_task.lock().unwrap() = Some(task);
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut command = command("kuaishou/kling-v3");
        let prompt = command.prompt.clone();
        command.parameters = Some(serde_json::json!({
            "vendor": "kuaishou",
            "mode": "pro",
            "cfgScale": 0.7,
            "negativePrompt": "blurry",
            "generationConfig": {
                "durationSeconds": 5,
                "aspectRatio": "16:9"
            }
        }));
        provider
            .dispatch(&sample_record("text_to_video"), &command, &context())
            .await
            .expect("Kling text-to-video dispatch succeeds");

        let request = gateway
            .last_kling_video_create_request
            .lock()
            .unwrap()
            .clone()
            .expect("Kling request captured");
        assert_eq!(request.model.as_deref(), Some("kling-v3"));
        assert_eq!(request.prompt, prompt);
        assert_eq!(request.aspect_ratio.as_deref(), Some("16:9"));
        assert_eq!(request.duration, Some(5));
        assert_eq!(request.mode.as_deref(), Some("pro"));
        assert_eq!(request.cfg_scale, Some(0.7));
        assert_eq!(request.negative_prompt.as_deref(), Some("blurry"));
    }

    #[tokio::test]
    async fn kling_start_end_frame_maps_image_tail_and_mode_from_resolution() {
        let gateway = Arc::new(ScriptedGateway::default());
        let mut task = KlingVideoGenerationTask::default();
        task.task_id = Some("kling-task-1".to_string());
        *gateway.kling_video_create_task.lock().unwrap() = Some(task);
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("kuaishou/kling-v3-omni");
        command.parameters = Some(serde_json::json!({
            "vendor": "kuaishou",
            "generationMode": "start_end_frame",
            "referenceImages": [
                { "url": "https://cdn.example/start.jpg" },
                { "url": "https://cdn.example/end.jpg" }
            ],
            "generationConfig": { "resolution": "1080p", "durationSeconds": 5 }
        }));
        provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect("kling start/end dispatch succeeds");

        let request = gateway
            .last_kling_video_create_request
            .lock()
            .unwrap()
            .clone()
            .expect("kling request captured");
        assert_eq!(
            request.image.as_deref(),
            Some("https://cdn.example/start.jpg")
        );
        assert_eq!(
            request.image_tail.as_deref(),
            Some("https://cdn.example/end.jpg")
        );
        assert_eq!(
            request.mode.as_deref(),
            Some("pro"),
            "1080p maps to Kling pro mode"
        );
        assert_eq!(request.duration, Some(5));
    }

    #[tokio::test]
    async fn vidu_reference_to_video_uses_the_reference_surface() {
        let gateway = Arc::new(ScriptedGateway::default());
        let mut task = cloudrouter_open_sdk::models::ViduVideoGenerationTask::default();
        task.task_id = Some("vidu-ref-task".to_string());
        *gateway.vidu_video_task.lock().unwrap() = Some(task);
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("vidu/viduq3");
        command.parameters = Some(serde_json::json!({
            "vendor": "vidu",
            "generationMode": "reference_to_video",
            "referenceImages": [
                { "url": "https://cdn.example/character.png" },
                { "url": "https://cdn.example/prop.png" }
            ],
            "generationConfig": { "resolution": "720p", "durationSeconds": 5 }
        }));
        provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect("vidu reference dispatch succeeds");

        let (surface, request) = gateway
            .last_vidu_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("vidu request captured");
        assert_eq!(surface, "reference2video");
        assert_eq!(
            request["images"],
            serde_json::json!([
                "https://cdn.example/character.png",
                "https://cdn.example/prop.png"
            ])
        );
        assert_eq!(request["resolution"], serde_json::json!("720p"));
    }

    #[tokio::test]
    async fn vidu_start_end_frame_uses_the_start_end_surface() {
        let gateway = Arc::new(ScriptedGateway::default());
        let mut task = cloudrouter_open_sdk::models::ViduVideoGenerationTask::default();
        task.task_id = Some("vidu-start-end-task".to_string());
        *gateway.vidu_video_task.lock().unwrap() = Some(task);
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut command = command("vidu/viduq3-pro");
        command.parameters = Some(serde_json::json!({
            "vendor": "vidu",
            "generationMode": "start_end_frame",
            // The role decides start/end even when the tail is listed first.
            "referenceAssets": [
                { "role": "last_frame", "kind": "image", "url": "https://cdn.example/end.png" },
                { "role": "first_frame", "kind": "image", "url": "https://cdn.example/start.png" }
            ],
            "generationConfig": { "durationSeconds": 5 }
        }));
        provider
            .dispatch(&sample_record("image_to_video"), &command, &context())
            .await
            .expect("vidu start/end dispatch succeeds");

        let (surface, request) = gateway
            .last_vidu_video_request
            .lock()
            .unwrap()
            .clone()
            .expect("vidu request captured");
        assert_eq!(surface, "start_end2video");
        assert_eq!(
            request["images"],
            serde_json::json!([
                "https://cdn.example/start.png",
                "https://cdn.example/end.png"
            ])
        );
    }

    #[tokio::test]
    async fn vidu_video_retrieve_pends_then_collects_successful_creations() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.vidu_video_creations.lock().unwrap() = Some(ViduTaskCreationsResponse {
            state: Some("processing".to_string()),
            task_id: Some("vidu-video-1".to_string()),
            ..Default::default()
        });
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut record = sample_record("text_to_video");
        record.source_provider = Some("vidu".to_string());
        record.source_job_id = Some("vidu-video-1".to_string());
        record.status = GenerationStatus::Running;

        let pending = provider
            .retrieve(&record, &context())
            .await
            .expect("vidu video retrieve succeeds")
            .expect("vidu video retrieve produces an outcome");
        assert_eq!(pending.record.status, GenerationStatus::Running);
        assert!(pending.results.is_empty());
        assert_eq!(
            pending.record.source_job_id.as_deref(),
            Some("vidu-video-1")
        );
        assert_eq!(
            gateway
                .last_vidu_video_retrieve_task_id
                .lock()
                .unwrap()
                .as_deref(),
            Some("vidu-video-1")
        );

        *gateway.vidu_video_creations.lock().unwrap() = Some(ViduTaskCreationsResponse {
            state: Some("success".to_string()),
            task_id: Some("vidu-video-1".to_string()),
            creations: Some(vec![ViduCreation {
                video_url: Some("https://cdn.example/vidu-video.mp4".to_string()),
                ..Default::default()
            }]),
            ..Default::default()
        });
        let done = provider
            .retrieve(&record, &context())
            .await
            .expect("vidu video retrieve succeeds")
            .expect("vidu video retrieve produces an outcome");
        assert_eq!(done.record.status, GenerationStatus::Succeeded);
        assert_eq!(done.results.len(), 1);
        assert_eq!(
            done.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("https://cdn.example/vidu-video.mp4")
        );
    }

    #[tokio::test]
    async fn vidu_video_retrieve_maps_failed_canceled_and_empty_states() {
        let gateway = Arc::new(ScriptedGateway::default());
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut record = sample_record("text_to_video");
        record.source_provider = Some("vidu".to_string());
        record.source_job_id = Some("vidu-video-2".to_string());
        record.status = GenerationStatus::Running;

        *gateway.vidu_video_creations.lock().unwrap() = Some(ViduTaskCreationsResponse {
            state: Some("failed".to_string()),
            err_code: Some("content_blocked".to_string()),
            task_id: Some("vidu-video-2".to_string()),
            ..Default::default()
        });
        let failed = provider
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("vidu video retrieve produces an outcome");
        assert_eq!(failed.record.status, GenerationStatus::Failed);
        assert!(failed
            .timeline_events
            .iter()
            .filter_map(|event| event.message.as_deref())
            .any(|message| message.contains("content_blocked")));

        *gateway.vidu_video_creations.lock().unwrap() = Some(ViduTaskCreationsResponse {
            state: Some("canceled".to_string()),
            task_id: Some("vidu-video-2".to_string()),
            ..Default::default()
        });
        let canceled = provider
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("vidu video retrieve produces an outcome");
        assert_eq!(canceled.record.status, GenerationStatus::Canceled);

        *gateway.vidu_video_creations.lock().unwrap() = Some(ViduTaskCreationsResponse {
            state: Some("success".to_string()),
            task_id: Some("vidu-video-2".to_string()),
            ..Default::default()
        });
        let empty = provider
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("vidu video retrieve produces an outcome");
        assert_eq!(empty.record.status, GenerationStatus::Failed);
        assert!(empty.results.is_empty());
    }

    #[tokio::test]
    async fn volcengine_video_retrieve_maps_query_states_and_preserves_task_id() {
        let gateway = Arc::new(ScriptedGateway::default());
        let provider = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut record = sample_record("text_to_video");
        record.source_provider = Some("volcengine".to_string());
        record.source_job_id = Some("volc-video-1".to_string());
        record.status = GenerationStatus::Running;

        *gateway.volcengine_video_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "id": "volc-video-1",
                "status": "running"
            }))
            .unwrap(),
        );
        let pending_outcome = provider
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("volcengine video retrieve produces an outcome");
        assert_eq!(pending_outcome.record.status, GenerationStatus::Running);
        assert_eq!(
            pending_outcome.record.source_job_id.as_deref(),
            Some("volc-video-1")
        );
        assert_eq!(
            gateway
                .last_volcengine_video_retrieve_task_id
                .lock()
                .unwrap()
                .as_deref(),
            Some("volc-video-1")
        );

        *gateway.volcengine_video_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "id": "volc-video-1",
                "status": "succeeded",
                "content": { "video_url": "https://cdn.example/volc-video.mp4" }
            }))
            .unwrap(),
        );
        let done = provider
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("volcengine video retrieve produces an outcome");
        assert_eq!(done.record.status, GenerationStatus::Succeeded);
        assert_eq!(done.results.len(), 1);
        assert_eq!(
            done.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("https://cdn.example/volc-video.mp4")
        );

        *gateway.volcengine_video_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "id": "volc-video-1",
                "status": "failed",
                "error": { "code": "InvalidParameter", "message": "bad seed" }
            }))
            .unwrap(),
        );
        let failed = provider
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("volcengine video retrieve produces an outcome");
        assert_eq!(failed.record.status, GenerationStatus::Failed);
        assert!(failed
            .timeline_events
            .iter()
            .filter_map(|event| event.message.as_deref())
            .any(|message| message.contains("InvalidParameter") && message.contains("bad seed")));

        *gateway.volcengine_video_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "id": "volc-video-1",
                "status": "cancelled"
            }))
            .unwrap(),
        );
        let canceled = provider
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("volcengine video retrieve produces an outcome");
        assert_eq!(canceled.record.status, GenerationStatus::Canceled);
    }
}

#[cfg(test)]
mod caller_binding_tests {
    use super::*;
    use std::sync::Mutex;

    struct RecordingGateway {
        seen: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl MediaSdkGateway for RecordingGateway {
        fn with_caller(&self, caller: &CallerCredentials) -> Arc<dyn MediaSdkGateway> {
            self.seen.lock().unwrap().push(caller.fingerprint());
            Arc::new(RecordingGateway {
                seen: Arc::clone(&self.seen),
            })
        }
    }

    #[test]
    fn binding_a_caller_rebinds_the_gateway_with_the_credential_fingerprint() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let adapter = VideoGenerationProviderAdapter::new(
            Arc::new(RecordingGateway {
                seen: Arc::clone(&seen),
            }),
            "vidu",
        );
        let caller = CallerCredentials::new(Some("auth".to_owned()), Some("access".to_owned()));
        let _bound = adapter.bind_caller(&caller);
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            [caller.fingerprint()],
            "a user-scoped video dispatch binds the gateway to the caller identity"
        );
    }
}
