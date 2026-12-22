//! Image generation vendor adapters.
//!
//! Supported vendor surfaces: OpenAI-compatible image generations/edits
//! (including `gpt-image-2`), Google nano-banana task API, Vidu reference to
//! image, Kling image generation, and Volcengine Ark image generation.

use std::sync::Arc;

use async_trait::async_trait;
use cloudrouter_open_sdk::models::{
    AlibabaImageGenerationRequest, ArkImageGenerationData, BlackForestLabsImageGenerationRequest,
    BytedanceImageGenerationRequest, MinimaxImageGenerationRequest, OpenAiImageEditRequest,
    OpenAiImageGenerationRequest, OpenAiImageReferenceInput, ProviderGeneratedMedia,
    RunwayTextToImageRequest, StabilityImageGenerationRequest, ViduReferenceToImageRequest,
    XaiImageEditRequest, XaiImageGenerationRequest, XaiImageUrl, ZhipuImageGenerationRequest,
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
    GeminiImageGenerationInstance, GeminiImageGenerationParameters, GeminiImageGenerationRequest,
    MediaSdkGateway, VolcengineImageData, VolcengineImageGenerationRequest,
};
use crate::usage::{usage_from_media, usage_from_openai_image_list, MediaUsageKind};
use crate::vendor::{resolve_vendor, GenerationCommandInputs, VendorSelection};
use crate::{
    canceled_outcome, failed_outcome, pending_outcome, record_outcome, status_from_vendor,
    succeeded_outcome, task_event, vendor_failure_message, with_resolved_vendor,
};

/// Image generation provider dispatching through the media gateway.
pub struct ImageGenerationProviderAdapter {
    gateway: Arc<dyn MediaSdkGateway>,
    default_vendor: String,
}

impl ImageGenerationProviderAdapter {
    /// Create an image provider bound to a media gateway.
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
impl GenerationProvider for ImageGenerationProviderAdapter {
    fn modality(&self) -> GenerationModality {
        GenerationModality::Image
    }

    fn operation_types(&self) -> Vec<&str> {
        vec!["text_to_image", "image_edit"]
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
        match selection.vendor.as_str() {
            // `midjourney` is deliberately absent: the Cloud Router gateway
            // publishes no `/midjourney` route, so routing it to the OpenAI
            // image surface would send Midjourney model ids to the wrong
            // upstream. It falls through to the explicit unsupported-vendor
            // error below and the pickers do not list it.
            "openai" => {
                self::surfaces::dispatch_openai(provider, &record, &selection, &inputs).await
            }
            "nano-banana" => {
                self::surfaces::dispatch_nano_banana(provider, &record, &selection, &inputs).await
            }
            "vidu" => self::surfaces::dispatch_vidu(provider, &record, &selection, &inputs).await,
            "kling" => self::surfaces::dispatch_kling(provider, &record, &selection, &inputs).await,
            "minimax" => self::surfaces::dispatch_minimax(provider, &record, &inputs).await,
            "volcengine" | "jimeng" => {
                self::surfaces::dispatch_volcengine(provider, &record, &selection, &inputs).await
            }
            "alibaba" => self::surfaces::dispatch_alibaba(provider, &record, &inputs).await,
            "black_forest_labs" => {
                self::surfaces::dispatch_black_forest_labs(provider, &record, &inputs).await
            }
            "runway" => self::surfaces::dispatch_runway(provider, &record, &inputs).await,
            "stability_ai" => {
                self::surfaces::dispatch_stability_ai(provider, &record, &inputs).await
            }
            "xai" => self::surfaces::dispatch_xai(provider, &record, &inputs).await,
            "zhipu" => self::surfaces::dispatch_zhipu(provider, &record, &inputs).await,
            "bytedance" => self::surfaces::dispatch_bytedance(provider, &record, &inputs).await,
            other => Err(GenerationsError::Provider(format!(
                "image vendor {other:?} is not supported by the generations provider adapter"
            ))),
        }
    }

    async fn retrieve(
        &self,
        record: &GenerationRecord,
        context: &GenerationsRequestContext,
    ) -> Result<Option<GenerationDispatchOutcome>, GenerationsError> {
        // The refresh path receives the authenticated request context too.
        // Polling must carry the same caller identity as dispatch: without this
        // binding a deployment without a service API key polls the open-api
        // query endpoint unauthenticated and every task looks stuck forever.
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
        let vendor = vendor_from_record(record);
        match vendor.as_str() {
            // The Gemini image face (`:generateImages`) is synchronous: a
            // dispatched command either already carries its predictions or
            // failed, so no vendor task id is ever persisted for it and the
            // refresh path has nothing to poll.
            "kling" => {
                let task = provider
                    .gateway
                    .kling_retrieve_image_generation(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                Ok(Some(self::surfaces::outcome_from_provider_task(
                    record,
                    &inputs,
                    &vendor,
                    task.task_id.as_deref().or(task.id.as_deref()),
                    task.status.as_deref().or(task.state.as_deref()),
                    task.images.clone().unwrap_or_default(),
                    task.error.as_ref().map(crate::task_error_message),
                    task.model.as_deref(),
                )))
            }
            "vidu" => {
                let task = provider
                    .gateway
                    .vidu_retrieve_image_creations(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                let status = status_from_vendor(task.state.as_deref());
                let err_code = task
                    .err_code
                    .as_deref()
                    .map(str::trim)
                    .filter(|code| !code.is_empty());
                match status {
                    GenerationStatus::Succeeded => {
                        let mut results = Vec::new();
                        for creation in task.creations.iter().flatten() {
                            if let Some(url) = creation
                                .image_url
                                .clone()
                                .or_else(|| creation.url.clone())
                                .or_else(|| creation.uri.clone())
                            {
                                results.push(image_result(record, &url, None));
                            }
                        }
                        if results.is_empty() {
                            return Ok(Some(failed_outcome(
                                record,
                                "vidu image task finished without media",
                            )));
                        }
                        let usage =
                            crate::usage::usage_from_vidu_creations(&vendor, &inputs, &task);
                        Ok(Some(finish_outcome(record, results, Some(usage))))
                    }
                    GenerationStatus::Failed => Ok(Some(failed_outcome(
                        record,
                        &vendor_failure_message("vidu image task failed", err_code),
                    ))),
                    GenerationStatus::Canceled => Ok(Some(canceled_outcome(record))),
                    _ if err_code.is_some() => Ok(Some(failed_outcome(
                        record,
                        &vendor_failure_message("vidu image task failed", err_code),
                    ))),
                    _ => Ok(Some(pending_outcome(record, task_id, Vec::new()))),
                }
            }
            "alibaba" => {
                let task = provider
                    .gateway
                    .alibaba_retrieve_task(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                let output = task.output.as_ref();
                let media = output
                    .map(|output| {
                        let mut media = output.results.clone().unwrap_or_default();
                        if media.is_empty() {
                            if let Some(url) = output.video_url.clone() {
                                media.push(ProviderGeneratedMedia {
                                    url: Some(url),
                                    ..Default::default()
                                });
                            }
                        }
                        media
                    })
                    .unwrap_or_default();
                let error = output
                    .and_then(|output| output.message.clone())
                    .or_else(|| task.output.as_ref().and_then(|o| o.code.clone()));
                Ok(Some(self::surfaces::outcome_from_provider_task(
                    record,
                    &inputs,
                    &vendor,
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
                let media = self::surfaces::black_forest_labs_media(&task.result);
                let error = self::surfaces::black_forest_labs_error(&task.details, &task.status);
                Ok(Some(self::surfaces::outcome_from_provider_task(
                    record,
                    &inputs,
                    &vendor,
                    task.id.as_deref(),
                    task.status.as_deref(),
                    media,
                    error,
                    None,
                )))
            }
            "runway" => {
                let task = provider
                    .gateway
                    .runway_retrieve_task(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                let media = self::surfaces::media_from_urls(
                    task.output.clone().unwrap_or_default().into_iter(),
                );
                let error = task.failure.clone().or_else(|| task.failure_code.clone());
                Ok(Some(self::surfaces::outcome_from_provider_task(
                    record,
                    &inputs,
                    &vendor,
                    task.id.as_deref(),
                    task.status.as_deref(),
                    media,
                    error,
                    None,
                )))
            }
            _ => Ok(None),
        }
    }
}

/// Vendor surfaces for image generation, split out of the trait impl.
mod surfaces {
    use super::*;

    pub(super) async fn dispatch_openai(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        let _ = selection;
        reject_unsupported_image_watermark("openai", inputs)?;
        // `gpt-image-2` is retired in the shared model catalog (its
        // `replacement_model` is the Sunburst edition). A command that omits
        // the model must not send a retired id that Cloud Router refuses to
        // route; the default tracks the active replacement instead.
        let model = model_or_default(inputs, "gpt-image-2.6-sunburst");
        if record.operation_type == "image_edit" {
            let images: Vec<OpenAiImageReferenceInput> = inputs
                .reference_images
                .iter()
                .map(|reference| reference.trim())
                .filter(|reference| !reference.is_empty())
                .map(|reference| OpenAiImageReferenceInput {
                    additional_properties: [("url".to_string(), serde_json::json!(reference))]
                        .into_iter()
                        .collect(),
                })
                .collect();
            if images.is_empty() {
                return Err(GenerationsError::InvalidInput(
                    "image_edit requires at least one reference image".to_string(),
                ));
            }
            if images.len() > 16 {
                return Err(GenerationsError::InvalidInput(
                    "openai image_edit accepts at most 16 reference images".to_string(),
                ));
            }
            let request = OpenAiImageEditRequest {
                images,
                model: Some(model.clone()),
                prompt: inputs.prompt.clone(),
                n: inputs.image_count,
                quality: inputs.quality.clone(),
                size: inputs.size.clone(),
                background: inputs.background.clone(),
                moderation: inputs.moderation.clone(),
                input_fidelity: inputs.input_fidelity.clone(),
                output_format: inputs.output_format.clone(),
                mask: inputs
                    .mask_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(|url| {
                        std::collections::HashMap::from([(
                            "image_url".to_string(),
                            url.to_string(),
                        )])
                    }),
                ..Default::default()
            };
            let list = adapter
                .gateway
                .openai_create_image_edit(&request)
                .await
                .map_err(crate::media_sdk_error)?;
            Ok(finish_outcome(
                record,
                list.data
                    .iter()
                    .map(|image| image_result_from_openai(record, image))
                    .collect(),
                Some(usage_from_openai_image_list("openai", inputs, &list)),
            ))
        } else {
            let request = OpenAiImageGenerationRequest {
                model: model.clone(),
                n: inputs.image_count,
                prompt: inputs.prompt.clone(),
                quality: inputs.quality.clone(),
                response_format: inputs.response_format.clone(),
                output_format: inputs.output_format.clone(),
                background: inputs.background.clone(),
                moderation: inputs.moderation.clone(),
                style: inputs.image_style.clone(),
                size: inputs.size.clone(),
                ..Default::default()
            };
            let list = adapter
                .gateway
                .openai_create_image_generation(&request)
                .await
                .map_err(crate::media_sdk_error)?;
            Ok(finish_outcome(
                record,
                list.data
                    .iter()
                    .map(|image| image_result_from_openai(record, image))
                    .collect(),
                Some(usage_from_openai_image_list("openai", inputs, &list)),
            ))
        }
    }

    pub(super) async fn dispatch_nano_banana(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        _selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("google", inputs)?;
        reject_unsupported_image_watermark("google", inputs)?;
        // The wired Gemini image ingress is the vendor-native
        // `/google/v1beta/models/{model}:generateImages` face (the
        // `/nano-banana/...` aggregator face is contract-published but the
        // routing contract declares it unrouted, so the gateway answers it
        // fail-closed). The surface is synchronous: predictions come back on
        // the create response instead of a vendor task id.
        //
        // Gemini instances accept base64-encoded reference bytes only, while
        // the command plane carries image URLs 鈥?reference-conditioned
        // commands cannot be translated faithfully and fail honestly instead
        // of silently dropping the references.
        if !inputs.reference_images.is_empty() {
            return Err(GenerationsError::InvalidInput(
                "gemini image generation does not accept reference image URLs; supply base64-encoded image bytes".to_string(),
            ));
        }
        let parameters = GeminiImageGenerationParameters {
            sample_count: inputs.image_count,
            aspect_ratio: inputs.aspect_ratio.clone(),
            person_generation: None,
        };
        let request = GeminiImageGenerationRequest {
            instances: vec![GeminiImageGenerationInstance {
                prompt: inputs.prompt.clone(),
                image: None,
            }],
            parameters: Some(parameters),
        };
        let response = adapter
            .gateway
            .gemini_create_image_generation(&inputs.model, &request)
            .await
            .map_err(crate::media_sdk_error)?;
        if let Some(error) = response.error.as_ref() {
            return Err(GenerationsError::Provider(crate::task_error_message(error)));
        }
        let locators = response.image_locators();
        if locators.is_empty() {
            return Err(GenerationsError::Provider(
                "gemini image generation finished without media".to_string(),
            ));
        }
        let media = locators
            .iter()
            .map(|(locator, _)| ProviderGeneratedMedia {
                url: Some(locator.clone()),
                ..ProviderGeneratedMedia::default()
            })
            .collect::<Vec<_>>();
        let results = locators
            .iter()
            .map(|(locator, mime_type)| image_result(record, locator, mime_type.as_deref()))
            .collect::<Vec<_>>();
        let mut usage = crate::usage::usage_from_media(
            "google",
            inputs,
            &media,
            crate::usage::MediaUsageKind::Image,
        );
        usage.model = Some(inputs.model.clone()).filter(|value| !value.is_empty());
        Ok(finish_outcome(record, results, Some(usage)))
    }

    pub(super) async fn dispatch_vidu(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        _selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("vidu", inputs)?;
        reject_unsupported_image_watermark("vidu", inputs)?;
        // The Vidu image surface is one endpoint for all three modes: no
        // `images` is text-to-image, one or more `images` is image editing /
        // reference-to-image. Requiring references here rejected every
        // text-to-image command on a Vidu image model.
        let images = (!inputs.reference_images.is_empty()).then(|| inputs.reference_images.clone());
        let request = ViduReferenceToImageRequest {
            aspect_ratio: inputs.aspect_ratio.clone(),
            callback_url: None,
            images,
            model: model_or_default(inputs, "viduq1-reference2image"),
            payload: None,
            prompt: inputs.prompt.clone(),
            resolution: inputs.vidu_resolution(),
            seed: inputs.seed,
            ..Default::default()
        };
        let task = adapter
            .gateway
            .vidu_create_reference_to_image(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        // Vidu is an asynchronous surface: the create response carries only a
        // task id, and the render is read back from
        // `GET /ent/v2/tasks/{task_id}/creations`. A response without one would
        // persist a `running` record with no `source_job_id`, which
        // `retrieve` can never poll — the command would sit in `running`
        // forever instead of failing. Refuse it here, exactly like the video
        // surfaces do.
        let Some(task_id) = task
            .task_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        else {
            return Err(GenerationsError::Provider(
                "vidu image task response is missing task_id".to_string(),
            ));
        };
        Ok(pending_outcome(
            record,
            task_id,
            vec![task_event(record, task_id)],
        ))
    }

    pub(super) async fn dispatch_kling(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        _selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("kling", inputs)?;
        reject_unsupported_image_watermark("kling", inputs)?;
        // The Kling image surface declares exactly one reference field
        // (`image`); `image_reference` is a usage hint (subject|face) and
        // `element_list` references the Kling element library. There is no
        // multi-reference input on this endpoint. The previous
        // `image_reference_list` extension was not in the vendor contract; refuse
        // extra references honestly rather than silently dropping them.
        let references: Vec<&str> = inputs
            .reference_images
            .iter()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .collect();
        if references.len() > 1 {
            return Err(GenerationsError::InvalidInput(format!(
                "kling image generation accepts one reference image, got {}; \
                 choose a model or vendor that supports multi-reference image editing",
                references.len()
            )));
        }
        let request = cloudrouter_open_sdk::models::KlingImageGenerationRequest {
            model_name: (!inputs.model.is_empty()).then(|| inputs.model.clone()),
            prompt: inputs.prompt.clone(),
            image: inputs.first_reference_image(),
            aspect_ratio: inputs.aspect_ratio.clone(),
            n: inputs.image_count,
            negative_prompt: inputs.negative_prompt.clone(),
            resolution: inputs.resolution.clone(),
            callback_url: None,
            ..Default::default()
        };
        let task = adapter
            .gateway
            .kling_create_image_generation(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        finish_task_dispatch(
            record,
            inputs,
            "kling",
            task.task_id.as_deref().or(task.id.as_deref()),
            task.status.as_deref().or(task.state.as_deref()),
            task.images.clone().unwrap_or_default(),
            task.error.as_ref().map(crate::task_error_message),
        )
    }

    pub(super) async fn dispatch_minimax(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("minimax", inputs)?;
        reject_unsupported_image_watermark("minimax", inputs)?;
        if inputs.quality.is_some()
            || inputs.output_format.is_some()
            || inputs.background.is_some()
            || inputs.moderation.is_some()
            || inputs.negative_prompt.is_some()
        {
            return Err(GenerationsError::InvalidInput(
                "minimax image surface does not support quality, outputFormat, background, moderation, or negativePrompt; omit those fields"
                    .to_string(),
            ));
        }
        let references: Vec<String> = inputs
            .reference_images
            .iter()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect();
        if record.operation_type == "image_edit" && references.is_empty() {
            return Err(GenerationsError::InvalidInput(
                "minimax image edit requires one subject reference image".to_string(),
            ));
        }
        if references.len() > 1 {
            return Err(GenerationsError::InvalidInput(
                "minimax image surface accepts at most one subject reference image".to_string(),
            ));
        }
        let subject_reference = references.first().map(|url| {
            vec![std::collections::HashMap::from([
                ("type".to_string(), "character".to_string()),
                ("image_file".to_string(), url.clone()),
            ])]
        });
        let model = model_or_default(inputs, "image-01");
        let (width, height) = if inputs.aspect_ratio.is_none() {
            inputs
                .size
                .as_deref()
                .and_then(parse_image_dimensions)
                .map(|(width, height)| (Some(width), Some(height)))
                .unwrap_or((None, None))
        } else {
            (None, None)
        };
        let response_format = inputs
            .response_format
            .as_deref()
            .map(|format| match format {
                "b64_json" | "base64" => "base64".to_string(),
                other => other.to_string(),
            });
        let request = MinimaxImageGenerationRequest {
            aspect_ratio: inputs.aspect_ratio.clone(),
            height,
            model: model.clone(),
            n: inputs.image_count,
            prompt: inputs.prompt.clone(),
            response_format: response_format.clone(),
            seed: inputs.seed,
            subject_reference,
            width,
            ..Default::default()
        };
        let response = adapter
            .gateway
            .minimax_create_image_generation(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        if let Some(base) = response.base_resp.as_ref() {
            if let Some(code) = base.status_code {
                if code != 0 {
                    return Err(GenerationsError::Provider(format!(
                        "minimax image generation failed with status {code}: {}",
                        base.status_msg.as_deref().unwrap_or("no message")
                    )));
                }
            }
        }
        let data = response.data.unwrap_or_default();
        let (locators, base64_response) = match data.image_urls.filter(|urls| !urls.is_empty()) {
            Some(urls) => (urls, false),
            None => (data.image_base64.unwrap_or_default(), true),
        };
        if locators.is_empty() {
            return Err(GenerationsError::Provider(
                "minimax image generation returned no images".to_string(),
            ));
        }
        let results = locators
            .iter()
            .map(|locator| {
                let locator = if base64_response && !locator.starts_with("data:") {
                    format!("data:image/png;base64,{locator}")
                } else {
                    locator.clone()
                };
                image_result(record, &locator, None)
            })
            .collect::<Vec<_>>();
        let mut usage = GenerationUsage::new("minimax");
        usage.model = Some(model);
        usage.image_count = results.len() as i64;
        Ok(finish_outcome(record, results, Some(usage)))
    }

    pub(super) async fn dispatch_volcengine(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        _selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("volcengine", inputs)?;
        let grouped_generation = inputs.image_count.filter(|count| *count > 1);
        let request = VolcengineImageGenerationRequest {
            model: model_or_default(inputs, "doubao-seedream-4-0-250828"),
            prompt: inputs.prompt.clone(),
            image: (!inputs.reference_images.is_empty()).then(|| inputs.reference_images.clone()),
            size: inputs.size.clone(),
            response_format: inputs.response_format.clone(),
            background: inputs.background.clone(),
            output_format: inputs.output_format.clone(),
            sequential_image_generation: grouped_generation.map(|_| "auto".to_string()),
            sequential_image_generation_options: grouped_generation
                .map(|count| std::collections::HashMap::from([("max_images".to_string(), count)])),
            seed: inputs.seed,
            watermark: inputs.watermark,
        };
        let response = adapter
            .gateway
            .volcengine_create_image_generation(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        let images = response.data.unwrap_or_default();
        let results = images
            .iter()
            .filter_map(volcengine_image_locator)
            .map(|(url, mime_type)| image_result(record, &url, mime_type))
            .collect::<Vec<_>>();
        let mut usage = GenerationUsage::new("volcengine");
        usage.model = Some(model_or_default(inputs, "doubao-seedream"));
        usage.image_count = results.len() as i64;
        if let Some(vendor_usage) = response.usage.as_ref() {
            usage.input_tokens = vendor_usage.total_tokens.unwrap_or_default();
        }
        Ok(finish_outcome(record, results, Some(usage)))
    }

    /// Build the dispatch outcome for a task-style image response that may
    /// already be finished.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_task_dispatch(
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
        vendor: &str,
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
                    .map(|url| image_result(record, &url, None))
                    .collect::<Vec<_>>();
                if results.is_empty() {
                    return Err(GenerationsError::Provider(format!(
                        "{vendor} image task {task_id} finished without media"
                    )));
                }
                Ok(finish_outcome(
                    record,
                    results,
                    Some(usage_from_media(
                        vendor,
                        inputs,
                        &media,
                        MediaUsageKind::Image,
                    )),
                ))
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

    /// Build an outcome from a retrieved provider task envelope.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn outcome_from_provider_task(
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
        vendor: &str,
        _task_id: Option<&str>,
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
                    .map(|url| image_result(record, &url, None))
                    .collect::<Vec<_>>();
                // A terminal success with no media is a failure: reporting an
                // empty success would make the caller believe a render was
                // delivered while nothing can be shown or downloaded.
                if results.is_empty() {
                    return failed_outcome(
                        record,
                        &format!("{vendor} image task finished without media"),
                    );
                }
                let mut usage = usage_from_media(vendor, inputs, &media, MediaUsageKind::Image);
                // The refresh path carries default inputs, so the
                // vendor-reported model is the only metering model source.
                if let Some(model) = vendor_model
                    .map(str::trim)
                    .filter(|model| !model.is_empty())
                {
                    usage.model = Some(model.to_string());
                }
                finish_outcome(record, results, Some(usage))
            }
            GenerationStatus::Failed => failed_outcome(
                record,
                &error.unwrap_or_else(|| "vendor task failed".to_string()),
            ),
            GenerationStatus::Canceled => canceled_outcome(record),
            _ => record_outcome({
                let mut pending = record.clone();
                pending.status = status_from_vendor(status);
                pending
            }),
        }
    }

    // -- Alibaba DashScope Wanx image ---------------------------------------

    pub(super) async fn dispatch_alibaba(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("alibaba", inputs)?;
        reject_unsupported_image_watermark("alibaba", inputs)?;
        let model = required_model(inputs, "alibaba")?;
        let mut input = std::collections::HashMap::new();
        input.insert("prompt".to_string(), inputs.prompt.clone());
        if let Some(negative) = inputs
            .negative_prompt
            .clone()
            .filter(|value| !value.trim().is_empty())
        {
            input.insert("negative_prompt".to_string(), negative);
        }
        let mut parameters = std::collections::HashMap::new();
        if let Some(size) = inputs.size.clone().filter(|value| !value.trim().is_empty()) {
            // DashScope writes dimensions as `1024*1024`.
            parameters.insert(
                "size".to_string(),
                size.replace(['x', 'X'], "*").trim().replace(" * ", "*"),
            );
        }
        if let Some(count) = inputs.image_count.filter(|value| *value > 0) {
            parameters.insert("n".to_string(), count.to_string());
        }
        if let Some(seed) = inputs.seed {
            parameters.insert("seed".to_string(), seed.to_string());
        }
        let request = AlibabaImageGenerationRequest {
            model: model.clone(),
            input,
            parameters: (!parameters.is_empty()).then_some(parameters),
        };
        let response = adapter
            .gateway
            .alibaba_create_image_generation(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        if let Some(code) = response
            .code
            .as_deref()
            .map(str::trim)
            .filter(|code| !code.is_empty())
        {
            return Err(GenerationsError::Provider(vendor_failure_message(
                "alibaba image submission failed",
                Some(code),
            )));
        }
        let output = response.output.as_ref();
        let media = output
            .map(|output| {
                let mut media = output.results.clone().unwrap_or_default();
                if media.is_empty() {
                    if let Some(url) = output.video_url.clone() {
                        media.push(ProviderGeneratedMedia {
                            url: Some(url),
                            ..Default::default()
                        });
                    }
                }
                media
            })
            .unwrap_or_default();
        let error = output
            .and_then(|output| output.message.clone())
            .or_else(|| response.message.clone());
        finish_task_dispatch(
            record,
            inputs,
            "alibaba",
            output.and_then(|output| output.task_id.as_deref()),
            output.and_then(|output| output.task_status.as_deref()),
            media,
            error,
        )
    }

    // -- Black Forest Labs FLUX image ---------------------------------------

    pub(super) async fn dispatch_black_forest_labs(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("black_forest_labs", inputs)?;
        reject_unsupported_image_watermark("black_forest_labs", inputs)?;
        let model = required_model(inputs, "black_forest_labs")?;
        // CloudRouter publishes `/v1/flux-{model}` and expects the suffix after
        // `flux-`; the catalog model id carries the full `flux-...` spelling.
        let model_suffix = model.strip_prefix("flux-").unwrap_or(&model);
        let (width, height) = inputs
            .size
            .as_deref()
            .and_then(parse_image_dimensions)
            .map(|(width, height)| (Some(width), Some(height)))
            .unwrap_or((None, None));
        let references = inputs
            .reference_images
            .iter()
            .filter(|url| !url.trim().is_empty())
            .cloned()
            .collect::<Vec<_>>();
        let request = BlackForestLabsImageGenerationRequest {
            prompt: inputs.prompt.clone(),
            aspect_ratio: inputs.aspect_ratio.clone(),
            width,
            height,
            output_format: inputs
                .output_format
                .clone()
                .or_else(|| inputs.response_format.clone()),
            seed: inputs.seed,
            // Text-to-image has no reference; an image edit sends the first
            // reference as the input image and any extra references through
            // the vendor's `images` list.
            input_image: (record.operation_type == "image_edit")
                .then(|| references.first().cloned())
                .flatten(),
            images: (references.len() > 1).then(|| references[1..].join(",")),
            ..Default::default()
        };
        let task = adapter
            .gateway
            .black_forest_labs_create_image_generation(model_suffix, &request)
            .await
            .map_err(crate::media_sdk_error)?;
        let media = black_forest_labs_media(&task.result);
        let error = black_forest_labs_error(&task.details, &task.status);
        finish_task_dispatch(
            record,
            inputs,
            "black_forest_labs",
            task.id.as_deref(),
            task.status.as_deref(),
            media,
            error,
        )
    }

    // -- Runway image --------------------------------------------------------

    pub(super) async fn dispatch_runway(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("runway", inputs)?;
        reject_unsupported_image_watermark("runway", inputs)?;
        let model = required_model(inputs, "runway")?;
        let reference_images = inputs
            .reference_images
            .iter()
            .filter(|url| !url.trim().is_empty())
            .map(|url| std::collections::HashMap::from([("uri".to_string(), url.clone())]))
            .collect::<Vec<_>>();
        let request = RunwayTextToImageRequest {
            prompt_text: inputs.prompt.clone(),
            model: Some(model.clone()),
            ratio: inputs.aspect_ratio.clone(),
            output_count: inputs.image_count,
            output_format: inputs
                .output_format
                .clone()
                .or_else(|| inputs.response_format.clone()),
            seed: inputs.seed,
            edit: (record.operation_type == "image_edit").then_some(true),
            reference_images: (!reference_images.is_empty()).then_some(reference_images),
            ..Default::default()
        };
        let accepted = adapter
            .gateway
            .runway_create_text_to_image(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        finish_task_dispatch(
            record,
            inputs,
            "runway",
            Some(accepted.id.as_str()),
            None,
            Vec::new(),
            None,
        )
    }

    // -- Stability AI Stable Image ------------------------------------------

    pub(super) async fn dispatch_stability_ai(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("stability_ai", inputs)?;
        reject_unsupported_image_watermark("stability_ai", inputs)?;
        let mode = inputs
            .mode
            .clone()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "core".to_string());
        let output_format = inputs
            .output_format
            .clone()
            .or_else(|| inputs.response_format.clone());
        let request = StabilityImageGenerationRequest {
            prompt: inputs.prompt.clone(),
            model: (!inputs.model.trim().is_empty()).then(|| inputs.model.clone()),
            aspect_ratio: inputs.aspect_ratio.clone(),
            negative_prompt: inputs.negative_prompt.clone(),
            seed: inputs.seed,
            output_format: output_format.clone(),
            cfg_scale: inputs.cfg_scale,
            image: (record.operation_type == "image_edit")
                .then(|| inputs.reference_images.first().cloned())
                .flatten(),
            ..Default::default()
        };
        let response = adapter
            .gateway
            .stability_create_image(&mode, &request)
            .await
            .map_err(crate::media_sdk_error)?;
        let finish_reason = response
            .finish_reason
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let Some(image) = response
            .image
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return Err(GenerationsError::Provider(vendor_failure_message(
                "stability image generation returned no image",
                finish_reason,
            )));
        };
        if let Some(reason) = finish_reason.filter(|reason| {
            !reason.eq_ignore_ascii_case("success") && !reason.eq_ignore_ascii_case("succeeded")
        }) {
            return Err(GenerationsError::Provider(format!(
                "stability image generation did not finish successfully: {reason}"
            )));
        }
        let mime = image_mime_from_format(output_format.as_deref());
        let mut usage = GenerationUsage::new("stability_ai");
        usage.model = Some(model_for_usage(inputs, "stable-image"));
        usage.image_count = 1;
        let result = image_result(record, &format!("data:{mime};base64,{image}"), Some(mime));
        Ok(finish_outcome(record, vec![result], Some(usage)))
    }

    // -- xAI Grok Imagine image ---------------------------------------------

    pub(super) async fn dispatch_xai(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("xai", inputs)?;
        reject_unsupported_image_watermark("xai", inputs)?;
        let response_format = inputs
            .response_format
            .clone()
            .or_else(|| Some("url".to_string()));
        let response = if record.operation_type == "image_edit" {
            let references = inputs
                .reference_images
                .iter()
                .filter(|url| !url.trim().is_empty())
                .map(|url| XaiImageUrl {
                    url: Some(url.clone()),
                    ..Default::default()
                })
                .collect::<Vec<_>>();
            if references.is_empty() {
                return Err(GenerationsError::InvalidInput(
                    "xai image edit requires at least one reference image".to_string(),
                ));
            }
            let request = XaiImageEditRequest {
                prompt: inputs.prompt.clone(),
                image: Some(references[0].clone()),
                images: (references.len() > 1).then(|| references[1..].to_vec()),
                model: (!inputs.model.trim().is_empty()).then(|| inputs.model.clone()),
                aspect_ratio: inputs.aspect_ratio.clone(),
                resolution: inputs.resolution.clone(),
                n: inputs.image_count,
                response_format: response_format.clone(),
                deferred: Some(false),
                ..Default::default()
            };
            adapter
                .gateway
                .xai_create_image_edit(&request)
                .await
                .map_err(crate::media_sdk_error)?
        } else {
            let request = XaiImageGenerationRequest {
                prompt: inputs.prompt.clone(),
                model: (!inputs.model.trim().is_empty()).then(|| inputs.model.clone()),
                aspect_ratio: inputs.aspect_ratio.clone(),
                resolution: inputs.resolution.clone(),
                n: inputs.image_count,
                response_format: response_format.clone(),
                deferred: Some(false),
                ..Default::default()
            };
            adapter
                .gateway
                .xai_create_image_generation(&request)
                .await
                .map_err(crate::media_sdk_error)?
        };
        let mut results = Vec::new();
        for image in &response.data {
            let url = image
                .url
                .clone()
                .filter(|value| !value.trim().is_empty())
                .or_else(|| {
                    image
                        .b64_json
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(|payload| {
                            format!(
                                "data:{};base64,{payload}",
                                image.mime_type.as_deref().unwrap_or("image/png")
                            )
                        })
                });
            if let Some(url) = url {
                results.push(image_result(record, &url, image.mime_type.as_deref()));
            }
        }
        if results.is_empty() {
            return Err(GenerationsError::Provider(
                "xai image generation returned no media".to_string(),
            ));
        }
        let mut usage = GenerationUsage::new("xai");
        usage.model = Some(model_for_usage(inputs, "grok-imagine-image"));
        usage.image_count = results.len() as i64;
        Ok(finish_outcome(record, results, Some(usage)))
    }

    // -- Zhipu CogView image ------------------------------------------------

    pub(super) async fn dispatch_zhipu(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("zhipu", inputs)?;
        let model = required_model(inputs, "zhipu")?;
        let request = ZhipuImageGenerationRequest {
            model: model.clone(),
            prompt: inputs.prompt.clone(),
            size: inputs.size.clone(),
            quality: inputs.quality.clone(),
            watermark_enabled: inputs.watermark,
            user_id: None,
        };
        let response = adapter
            .gateway
            .zhipu_create_image_generation(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        let results = response
            .data
            .iter()
            .flatten()
            .filter(|image| !image.url.trim().is_empty())
            .map(|image| image_result(record, &image.url, None))
            .collect::<Vec<_>>();
        if results.is_empty() {
            return Err(GenerationsError::Provider(
                "zhipu image generation returned no media".to_string(),
            ));
        }
        let mut usage = GenerationUsage::new("zhipu");
        usage.model = Some(model);
        usage.image_count = results.len() as i64;
        Ok(finish_outcome(record, results, Some(usage)))
    }

    // -- ByteDance Seedream image -------------------------------------------

    pub(super) async fn dispatch_bytedance(
        adapter: &ImageGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_openai_only_image_controls("bytedance", inputs)?;
        if inputs.seed.is_some() {
            return Err(GenerationsError::InvalidInput(
                "bytedance image surface does not accept seed; omit it or choose a vendor that supports seeds"
                    .to_string(),
            ));
        }
        let grouped_generation = inputs.image_count.filter(|count| *count > 1);
        let model = model_or_default(inputs, "doubao-seedream-4-0-250828");
        let request = BytedanceImageGenerationRequest {
            model: model.clone(),
            prompt: (!inputs.prompt.trim().is_empty()).then(|| inputs.prompt.clone()),
            image: inputs.first_reference_image(),
            size: inputs.size.clone(),
            response_format: inputs.response_format.clone(),
            background: inputs.background.clone(),
            output_format: inputs.output_format.clone(),
            sequential_image_generation: grouped_generation.map(|_| "auto".to_string()),
            sequential_image_generation_options: grouped_generation.map(|count| {
                std::collections::HashMap::from([("max_images".to_string(), count.to_string())])
            }),
            watermark: inputs.watermark,
            ..Default::default()
        };
        let response = adapter
            .gateway
            .bytedance_create_image_generation(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        if let Some(error) = response.error.as_ref() {
            return Err(GenerationsError::Provider(crate::task_error_message(error)));
        }
        let images = response.data.unwrap_or_default();
        let results = images
            .iter()
            .filter_map(bytedance_image_locator)
            .map(|(url, mime_type)| image_result(record, &url, mime_type))
            .collect::<Vec<_>>();
        if results.is_empty() {
            return Err(GenerationsError::Provider(
                "bytedance image generation returned no media".to_string(),
            ));
        }
        let mut usage = GenerationUsage::new("bytedance");
        usage.model = Some(model);
        usage.image_count = results.len() as i64;
        Ok(finish_outcome(record, results, Some(usage)))
    }

    /// Resolve one Seedream image record to a renderable locator.
    fn bytedance_image_locator(
        image: &ArkImageGenerationData,
    ) -> Option<(String, Option<&'static str>)> {
        if let Some(url) = image
            .url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
        {
            return Some((url.to_string(), None));
        }
        let payload = image.b64_json.as_deref()?.trim();
        if payload.is_empty() {
            return None;
        }
        let mime_type = match image
            .output_format
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("jpg") | Some("jpeg") => "image/jpeg",
            Some("webp") => "image/webp",
            Some("gif") => "image/gif",
            _ => "image/png",
        };
        Some((
            format!("data:{mime_type};base64,{payload}"),
            Some(mime_type),
        ))
    }

    /// Convert BFL's flat `result` map into generated-media entries.
    ///
    /// FLUX answers `result.sample` (image) or `result.video`; some models use
    /// the generic `url`. The map is flat strings, so reading these keys keeps
    /// the generated task model usable without another envelope.
    pub(super) fn black_forest_labs_media(
        result: &Option<std::collections::HashMap<String, String>>,
    ) -> Vec<ProviderGeneratedMedia> {
        let Some(result) = result else {
            return Vec::new();
        };
        let mut media = Vec::new();
        for key in ["sample", "url", "image", "video"] {
            let Some(url) = result.get(key) else {
                continue;
            };
            let url = url.trim();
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
        media
    }

    /// Render BFL's diagnostic details (or bare status) as an error message.
    pub(super) fn black_forest_labs_error(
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

    pub(super) fn media_from_urls(
        urls: impl Iterator<Item = String>,
    ) -> Vec<ProviderGeneratedMedia> {
        urls.filter(|url| !url.trim().is_empty())
            .map(|url| ProviderGeneratedMedia {
                url: Some(url.trim().to_string()),
                ..Default::default()
            })
            .collect()
    }
}

/// Require a caller-supplied model for vendors whose upstream has no safe
/// generic default (the catalog always sends one for these surfaces).
fn required_model(
    inputs: &GenerationCommandInputs,
    vendor: &str,
) -> Result<String, GenerationsError> {
    let model = inputs.model.trim();
    if model.is_empty() {
        Err(GenerationsError::InvalidInput(format!(
            "{vendor} requires a model id; pass the catalog model"
        )))
    } else {
        Ok(model.to_string())
    }
}

fn model_for_usage(inputs: &GenerationCommandInputs, default: &str) -> String {
    if inputs.model.trim().is_empty() {
        default.to_string()
    } else {
        inputs.model.clone()
    }
}

fn image_mime_from_format(format: Option<&str>) -> &'static str {
    match format
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "image/png",
    }
}

/// Shared helper assembling a succeeded outcome with results and usage.
pub(super) fn finish_outcome(
    record: &GenerationRecord,
    results: Vec<GenerationResult>,
    usage: Option<GenerationUsage>,
) -> GenerationDispatchOutcome {
    succeeded_outcome(record, results, usage, Vec::new())
}

fn image_result_from_openai(
    record: &GenerationRecord,
    image: &cloudrouter_open_sdk::models::OpenAiImage,
) -> GenerationResult {
    // gpt-image models answer base64-only (no hosted `url`); surface the
    // payload as a data URI so the result keeps a renderable locator instead
    // of an empty one.
    let url = image
        .url
        .clone()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| openai_b64_data_uri(image));
    image_result(
        record,
        url.as_deref().unwrap_or_default(),
        image.mime_type.as_deref(),
    )
}

fn openai_b64_data_uri(image: &cloudrouter_open_sdk::models::OpenAiImage) -> Option<String> {
    let payload = image.b64_json.as_deref()?.trim();
    (!payload.is_empty()).then(|| {
        format!(
            "data:{};base64,{payload}",
            image.mime_type.as_deref().unwrap_or("image/png")
        )
    })
}

/// Resolve one Ark image record to a renderable locator. Ark returns either
/// `url` or `b64_json` depending on `response_format`; base64 output must not
/// be dropped just because no download URL exists.
fn volcengine_image_locator(image: &VolcengineImageData) -> Option<(String, Option<&'static str>)> {
    if let Some(url) = image
        .url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Some((url.to_string(), None));
    }
    let payload = image
        .b64_json
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let mime_type = match image
        .output_format
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/png",
    };
    Some((
        format!("data:{mime_type};base64,{payload}"),
        Some(mime_type),
    ))
}

fn image_result(record: &GenerationRecord, url: &str, mime_type: Option<&str>) -> GenerationResult {
    GenerationResult {
        id: format!("{}:image-{}", record.id, uuid::Uuid::new_v4()),
        generation_id: record.id.clone(),
        result_type: "image".to_string(),
        drive_space_id: None,
        drive_node_id: None,
        drive_uri: None,
        resource_snapshot: Some(MediaResource {
            media_resource_id: None,
            kind: Some("image".to_string()),
            source: Some("generated".to_string()),
            url: Some(url.to_string()),
            public_url: Some(url.to_string()),
            uri: Some(url.to_string()),
            media_type: Some("image".to_string()),
            content_type: mime_type.map(str::to_string),
            width: None,
            height: None,
            duration_ms: None,
            size_bytes: None,
            checksum_sha256: None,
            metadata: None,
            expires_at: None,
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

fn parse_image_dimensions(size: &str) -> Option<(i64, i64)> {
    let (width, height) = size
        .trim()
        .split_once('x')
        .or_else(|| size.trim().split_once('X'))?;
    let width = width
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|value| *value > 0)?;
    let height = height
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|value| *value > 0)?;
    Some((width, height))
}

fn reject_openai_only_image_controls(
    vendor: &str,
    inputs: &GenerationCommandInputs,
) -> Result<(), GenerationsError> {
    if inputs.mask_url.is_some() || inputs.input_fidelity.is_some() {
        return Err(GenerationsError::InvalidInput(format!(
            "{vendor} image surface does not support mask or inputFidelity; choose the openai/gpt-image vendor or omit those fields"
        )));
    }
    if inputs.image_style.is_some() {
        return Err(GenerationsError::InvalidInput(format!(
            "{vendor} image surface does not support style; choose the openai/gpt-image vendor or omit it"
        )));
    }
    Ok(())
}

fn reject_unsupported_image_watermark(
    vendor: &str,
    inputs: &GenerationCommandInputs,
) -> Result<(), GenerationsError> {
    if inputs.watermark.is_some() {
        return Err(GenerationsError::InvalidInput(format!(
            "{vendor} image surface does not support watermark; choose volcengine/jimeng or omit it"
        )));
    }
    Ok(())
}

fn vendor_from_record(record: &GenerationRecord) -> String {
    record
        .source_provider
        .clone()
        .unwrap_or_else(|| "openai".to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cloudrouter_open_sdk::models::{OpenAiImage, ViduCreation, ViduTaskCreationsResponse};
    use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
    use sdkwork_intelligence_generations_service::domain::models::{
        CreateGenerationCommandRequest, GenerationModality, GenerationStatus,
    };
    use sdkwork_intelligence_generations_service::ports::GenerationProvider;

    use crate::gateway::test_support::ScriptedGateway;
    use crate::image::ImageGenerationProviderAdapter;

    fn sample_record(
        operation_type: &str,
    ) -> sdkwork_intelligence_generations_service::domain::models::GenerationRecord {
        sdkwork_intelligence_generations_service::domain::models::GenerationRecord {
            conversation_id: None,
            id: "gen-1".to_string(),
            tenant_id: "tenant-1".to_string(),
            organization_id: None,
            user_id: "user-1".to_string(),
            modality: GenerationModality::Image,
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

    fn command(
        model: &str,
        parameters: Option<serde_json::Value>,
    ) -> CreateGenerationCommandRequest {
        CreateGenerationCommandRequest {
            conversation_id: None,
            tenant_id: "tenant-1".to_string(),
            organization_id: None,
            prompt: "a precise router diagram".to_string(),
            model: Some(model.to_string()),
            input_asset_ids: None,
            parameters,
        }
    }

    fn context() -> GenerationsRequestContext {
        GenerationsRequestContext::from_parts(
            "tenant-1".to_string(),
            "user-1".to_string(),
            "trace-1".to_string(),
        )
    }

    fn reference_parameters(entries: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "vendor": "openai",
            "referenceImages": entries,
            "generationConfig": {
                "aspectRatio": "1:1",
                "imageCount": 2,
                "size": "1024x1024",
                "quality": "high",
                "responseFormat": "url"
            }
        })
    }

    #[tokio::test]
    async fn openai_text_to_image_forwards_size_quality_count_and_format() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.openai_image_generation.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::OpenAiImageList {
                created: 0,
                data: vec![OpenAiImage {
                    url: Some("https://cdn.example/out.png".to_string()),
                    ..OpenAiImage::default()
                }],
                usage: None,
            });
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut parameters = reference_parameters(serde_json::json!([]));
        parameters["background"] = serde_json::json!("transparent");
        parameters["moderation"] = serde_json::json!("low");
        parameters["outputFormat"] = serde_json::json!("webp");
        parameters["style"] = serde_json::json!("vivid");

        let outcome = provider
            .dispatch(
                &sample_record("text_to_image"),
                &command("openai/gpt-image-2", Some(parameters)),
                &context(),
            )
            .await
            .expect("openai dispatch succeeds");

        let request = gateway
            .last_openai_image_request
            .lock()
            .unwrap()
            .clone()
            .expect("openai request captured");
        assert_eq!(
            request.model, "gpt-image-2",
            "the vendor prefix is stripped"
        );
        assert_eq!(request.n, Some(2));
        assert_eq!(request.size.as_deref(), Some("1024x1024"));
        assert_eq!(request.quality.as_deref(), Some("high"));
        assert_eq!(request.response_format.as_deref(), Some("url"));
        assert_eq!(request.background.as_deref(), Some("transparent"));
        assert_eq!(request.moderation.as_deref(), Some("low"));
        assert_eq!(request.output_format.as_deref(), Some("webp"));
        assert_eq!(request.style.as_deref(), Some("vivid"));
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            outcome.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("https://cdn.example/out.png")
        );
    }

    #[tokio::test]
    async fn openai_b64_only_response_becomes_a_data_uri() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.openai_image_generation.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::OpenAiImageList {
                created: 0,
                data: vec![OpenAiImage {
                    b64_json: Some("aW1hZ2VieXRlcw==".to_string()),
                    ..OpenAiImage::default()
                }],
                usage: None,
            });
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");

        let outcome = provider
            .dispatch(
                &sample_record("text_to_image"),
                &command("openai/gpt-image-2", None),
                &context(),
            )
            .await
            .expect("openai dispatch succeeds");

        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        let snapshot = outcome.results[0].resource_snapshot.as_ref().unwrap();
        assert_eq!(
            snapshot.url.as_deref(),
            Some("data:image/png;base64,aW1hZ2VieXRlcw=="),
            "base64-only gpt-image output stays renderable"
        );
    }

    #[tokio::test]
    async fn openai_image_omitted_model_uses_active_catalog_id() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.openai_image_generation.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::OpenAiImageList {
                created: 0,
                data: vec![OpenAiImage {
                    url: Some("https://cdn.example/default.png".to_string()),
                    ..OpenAiImage::default()
                }],
                usage: None,
            });
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
        provider
            .dispatch(
                &sample_record("text_to_image"),
                &command("", None),
                &context(),
            )
            .await
            .expect("openai dispatch succeeds");
        assert_eq!(
            gateway
                .last_openai_image_request
                .lock()
                .unwrap()
                .as_ref()
                .expect("openai request captured")
                .model,
            "gpt-image-2.6-sunburst"
        );
    }

    #[tokio::test]
    async fn openai_image_edit_forwards_all_references_mask_and_output_options() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.openai_image_edit_list.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::OpenAiImageList {
                created: 0,
                data: vec![OpenAiImage {
                    url: Some("https://cdn.example/edited.png".to_string()),
                    ..OpenAiImage::default()
                }],
                usage: None,
            });
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut parameters = reference_parameters(serde_json::json!([
            { "url": "https://cdn.example/ref-1.png" },
            { "url": "https://cdn.example/ref-2.png" }
        ]));
        parameters["mask"] = serde_json::json!("https://cdn.example/mask.png");
        parameters["background"] = serde_json::json!("transparent");
        parameters["moderation"] = serde_json::json!("low");
        parameters["inputFidelity"] = serde_json::json!("high");
        parameters["outputFormat"] = serde_json::json!("webp");

        provider
            .dispatch(
                &sample_record("image_edit"),
                &command("openai/gpt-image-2", Some(parameters)),
                &context(),
            )
            .await
            .expect("openai edit dispatch succeeds");

        let request = gateway
            .last_openai_image_edit_request
            .lock()
            .unwrap()
            .clone()
            .expect("openai edit request captured");
        assert_eq!(request.prompt, "a precise router diagram");
        let references: Vec<&str> = request
            .images
            .iter()
            .filter_map(|reference| {
                reference
                    .additional_properties
                    .get("url")
                    .and_then(serde_json::Value::as_str)
            })
            .collect();
        assert_eq!(
            references,
            vec![
                "https://cdn.example/ref-1.png",
                "https://cdn.example/ref-2.png"
            ],
            "every reference and its user-given order reach the edit request"
        );
        assert_eq!(
            request
                .mask
                .as_ref()
                .and_then(|mask| mask.get("image_url"))
                .map(String::as_str),
            Some("https://cdn.example/mask.png")
        );
        assert_eq!(request.n, Some(2));
        assert_eq!(request.size.as_deref(), Some("1024x1024"));
        assert_eq!(request.quality.as_deref(), Some("high"));
        assert_eq!(request.background.as_deref(), Some("transparent"));
        assert_eq!(request.moderation.as_deref(), Some("low"));
        assert_eq!(request.input_fidelity.as_deref(), Some("high"));
        assert_eq!(request.output_format.as_deref(), Some("webp"));
    }

    #[tokio::test]
    async fn kling_single_reference_rides_the_image_field() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.kling_image_create_task.lock().unwrap() =
            Some(crate::gateway::ProviderImageGenerationTask {
                task_id: Some("kling-task-1".to_string()),
                ..crate::gateway::ProviderImageGenerationTask::default()
            });
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut parameters = reference_parameters(serde_json::json!([
            { "url": "https://cdn.example/ref.png" }
        ]));
        parameters["vendor"] = serde_json::json!("kling");
        parameters["negativePrompt"] = serde_json::json!("blurry, watermark");
        parameters["resolution"] = serde_json::json!("2k");
        let outcome = provider
            .dispatch(
                &sample_record("text_to_image"),
                &command("kling/kling-v2-6", Some(parameters)),
                &context(),
            )
            .await
            .expect("kling dispatch succeeds");

        let request = gateway
            .last_kling_image_request
            .lock()
            .unwrap()
            .clone()
            .expect("kling request captured");
        assert_eq!(request.model_name.as_deref(), Some("kling-v2-6"));
        assert_eq!(
            request.image.as_deref(),
            Some("https://cdn.example/ref.png")
        );
        assert_eq!(request.aspect_ratio.as_deref(), Some("1:1"));
        assert_eq!(request.n, Some(2));
        assert_eq!(
            request.negative_prompt.as_deref(),
            Some("blurry, watermark")
        );
        assert_eq!(request.resolution.as_deref(), Some("2k"));
        assert_eq!(outcome.record.status, GenerationStatus::Running);
        assert_eq!(
            outcome.record.source_job_id.as_deref(),
            Some("kling-task-1")
        );
        assert_eq!(outcome.record.source_provider.as_deref(), Some("kling"));
    }

    #[tokio::test]
    async fn kling_multi_reference_is_rejected_honestly() {
        let gateway = Arc::new(ScriptedGateway::default());
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");

        // The Kling image contract accepts one reference (`image`); there is
        // no multi-reference field. Sending the old `image_reference_list`
        // extension was contract-invalid, so extra references must fail
        // loudly instead of being silently dropped.
        let mut parameters = reference_parameters(serde_json::json!([
            { "url": "https://cdn.example/ref-1.png" },
            { "url": "https://cdn.example/ref-2.png" },
            { "url": "https://cdn.example/ref-3.png" }
        ]));
        parameters["vendor"] = serde_json::json!("kling");
        let error = provider
            .dispatch(
                &sample_record("text_to_image"),
                &command("kling/kling-v2-master", Some(parameters)),
                &context(),
            )
            .await
            .expect_err("multiple references are not supported by the Kling image surface");
        assert!(
            error.to_string().contains("one reference image"),
            "the rejection names the vendor limit: {error}"
        );
        assert!(
            gateway.last_kling_image_request.lock().unwrap().is_none(),
            "no contract-invalid request reaches the vendor"
        );
    }

    #[tokio::test]
    async fn openai_only_mask_controls_are_not_silently_dropped_by_other_vendors() {
        for vendor in ["google", "vidu", "kling", "jimeng"] {
            let gateway = Arc::new(ScriptedGateway::default());
            let provider = ImageGenerationProviderAdapter::new(gateway, "openai");
            let mut parameters = reference_parameters(serde_json::json!([
                { "url": "https://cdn.example/ref.png" }
            ]));
            parameters["vendor"] = serde_json::json!(vendor);
            parameters["mask"] = serde_json::json!("https://cdn.example/mask.png");
            let error = provider
                .dispatch(
                    &sample_record("image_edit"),
                    &command("catalog/image-edit", Some(parameters)),
                    &context(),
                )
                .await
                .expect_err("vendors without mask support must reject it");
            assert!(
                error
                    .to_string()
                    .contains("does not support mask or inputFidelity"),
                "{vendor} must fail closed instead of dropping the mask: {error}"
            );
        }
    }

    #[tokio::test]
    async fn minimax_image_text_to_image_forwards_render_and_response_controls() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.minimax_image_generation.lock().unwrap() = Some(
            cloudrouter_open_sdk::models::MinimaxImageGenerationResponse {
                base_resp: Some(cloudrouter_open_sdk::models::MinimaxBaseResp {
                    status_code: Some(0),
                    status_msg: Some("success".to_string()),
                }),
                data: Some(cloudrouter_open_sdk::models::MinimaxImageData {
                    image_urls: Some(vec![
                        "https://cdn.example/minimax-1.png".to_string(),
                        "https://cdn.example/minimax-2.png".to_string(),
                    ]),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
        let command = command(
            "minimax/image-01",
            Some(serde_json::json!({
                "vendor": "minimax",
                "seed": 42,
                "generationConfig": {
                    "aspectRatio": "16:9",
                    "imageCount": 2,
                    "responseFormat": "url"
                }
            })),
        );
        let outcome = provider
            .dispatch(&sample_record("text_to_image"), &command, &context())
            .await
            .expect("minimax image dispatch succeeds");
        assert_eq!(outcome.record.source_provider.as_deref(), Some("minimax"));
        assert_eq!(outcome.results.len(), 2);
        let usage = outcome.usage.as_ref().unwrap();
        assert_eq!(usage.model.as_deref(), Some("image-01"));
        assert_eq!(usage.image_count, 2);
        let request = gateway
            .last_minimax_image_request
            .lock()
            .unwrap()
            .clone()
            .expect("minimax image request captured");
        assert_eq!(request.model, "image-01");
        assert_eq!(request.prompt, "a precise router diagram");
        assert_eq!(request.n, Some(2));
        assert_eq!(request.aspect_ratio.as_deref(), Some("16:9"));
        assert_eq!(request.seed, Some(42));
        assert_eq!(request.response_format.as_deref(), Some("url"));
        assert!(request.width.is_none() && request.height.is_none());
        assert!(request.subject_reference.is_none());
    }

    #[tokio::test]
    async fn minimax_image_edit_maps_subject_reference_and_base64_response() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.minimax_image_generation.lock().unwrap() = Some(
            cloudrouter_open_sdk::models::MinimaxImageGenerationResponse {
                base_resp: Some(cloudrouter_open_sdk::models::MinimaxBaseResp {
                    status_code: Some(0),
                    status_msg: Some("success".to_string()),
                }),
                data: Some(cloudrouter_open_sdk::models::MinimaxImageData {
                    image_base64: Some(vec!["aW1hZ2U=".to_string()]),
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
        let command = command(
            "minimax/image-01-live",
            Some(serde_json::json!({
                "vendor": "minimax",
                "referenceImages": [{ "url": "https://cdn.example/portrait.png" }],
                "generationConfig": { "responseFormat": "base64" }
            })),
        );
        let outcome = provider
            .dispatch(&sample_record("image_edit"), &command, &context())
            .await
            .expect("minimax subject-reference dispatch succeeds");
        assert_eq!(
            outcome.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("data:image/png;base64,aW1hZ2U=")
        );
        let request = gateway
            .last_minimax_image_request
            .lock()
            .unwrap()
            .clone()
            .expect("minimax image request captured");
        assert_eq!(request.model, "image-01-live");
        assert_eq!(request.response_format.as_deref(), Some("base64"));
        let reference = request
            .subject_reference
            .as_ref()
            .and_then(|items| items.first())
            .expect("subject reference captured");
        assert_eq!(reference.get("type").map(String::as_str), Some("character"));
        assert_eq!(
            reference.get("image_file").map(String::as_str),
            Some("https://cdn.example/portrait.png")
        );
    }

    #[tokio::test]
    async fn unsupported_image_controls_fail_closed_before_dispatch() {
        for vendor in ["google", "vidu", "kling", "jimeng"] {
            let gateway = Arc::new(ScriptedGateway::default());
            let provider = ImageGenerationProviderAdapter::new(gateway, "openai");
            let mut parameters = reference_parameters(serde_json::json!([]));
            parameters["vendor"] = serde_json::json!(vendor);
            parameters["style"] = serde_json::json!("vivid");
            let error = provider
                .dispatch(
                    &sample_record("text_to_image"),
                    &command("catalog/image", Some(parameters)),
                    &context(),
                )
                .await
                .expect_err("style is only supported by OpenAI image generation");
            assert!(
                error.to_string().contains("does not support style"),
                "{vendor} must reject style instead of dropping it: {error}"
            );
        }

        for vendor in ["openai", "google", "vidu", "kling"] {
            let gateway = Arc::new(ScriptedGateway::default());
            let provider = ImageGenerationProviderAdapter::new(gateway, "openai");
            let mut parameters = reference_parameters(serde_json::json!([]));
            parameters["vendor"] = serde_json::json!(vendor);
            parameters["watermark"] = serde_json::json!(true);
            let error = provider
                .dispatch(
                    &sample_record("text_to_image"),
                    &command("catalog/image", Some(parameters)),
                    &context(),
                )
                .await
                .expect_err("watermark is only supported by Volcengine/Jimeng image generation");
            assert!(
                error.to_string().contains("does not support watermark"),
                "{vendor} must reject watermark instead of dropping it: {error}"
            );
        }
    }

    #[tokio::test]
    async fn kling_retrieve_collects_succeeded_images() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.kling_image_retrieve_task.lock().unwrap() =
            Some(crate::gateway::ProviderImageGenerationTask {
                task_id: Some("kling-task-1".to_string()),
                status: Some("succeed".to_string()),
                model: Some("kling-image-v2".to_string()),
                images: Some(vec![cloudrouter_open_sdk::models::ProviderGeneratedMedia {
                    url: Some("https://cdn.example/kling.png".to_string()),
                    ..cloudrouter_open_sdk::models::ProviderGeneratedMedia::default()
                }]),
                ..crate::gateway::ProviderImageGenerationTask::default()
            });
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut record = sample_record("text_to_image");
        record.source_provider = Some("kling".to_string());
        record.source_job_id = Some("kling-task-1".to_string());
        let outcome = provider
            .retrieve(&record, &context())
            .await
            .expect("kling retrieve succeeds")
            .expect("kling retrieve produces an outcome");

        assert_eq!(
            gateway
                .last_kling_image_retrieve_task_id
                .lock()
                .unwrap()
                .as_deref(),
            Some("kling-task-1")
        );
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            outcome.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("https://cdn.example/kling.png")
        );
        // The refresh path holds no original command, so the vendor-reported
        // model is the metering model.
        let usage = outcome.usage.expect("usage is reported");
        assert_eq!(usage.model.as_deref(), Some("kling-image-v2"));
        assert_eq!(usage.image_count, 1);
    }

    #[tokio::test]
    async fn vidu_reference_to_image_forwards_every_reference_and_pends() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.vidu_image_task.lock().unwrap() =
            Some(serde_json::from_str(r#"{"task_id": "vidu-task-1"}"#).expect("vidu task fixture"));
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut parameters = reference_parameters(serde_json::json!([
            { "url": "https://cdn.example/ref-1.png" },
            { "url": "https://cdn.example/ref-2.png" }
        ]));
        parameters["vendor"] = serde_json::json!("vidu");
        parameters["seed"] = serde_json::json!(42);
        let outcome = provider
            .dispatch(
                &sample_record("text_to_image"),
                &command("vidu/viduq1-reference2image", Some(parameters)),
                &context(),
            )
            .await
            .expect("vidu dispatch succeeds");

        let request = gateway
            .last_vidu_image_request
            .lock()
            .unwrap()
            .clone()
            .expect("vidu request captured");
        assert_eq!(request.model, "viduq1-reference2image");
        assert_eq!(
            request.images.as_deref(),
            Some(
                [
                    "https://cdn.example/ref-1.png".to_string(),
                    "https://cdn.example/ref-2.png".to_string()
                ]
                .as_slice()
            )
        );
        assert_eq!(request.aspect_ratio.as_deref(), Some("1:1"));
        assert_eq!(request.seed, Some(42));
        assert_eq!(outcome.record.status, GenerationStatus::Running);
        assert_eq!(outcome.record.source_job_id.as_deref(), Some("vidu-task-1"));
    }

    #[tokio::test]
    async fn vidu_text_to_image_omits_images_when_no_reference_is_supplied() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.vidu_image_task.lock().unwrap() =
            Some(serde_json::from_str(r#"{"task_id": "vidu-task-2"}"#).expect("vidu task fixture"));
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");

        // Vidu's image surface covers text-to-image with no `images`; it must
        // not be rejected as a missing reference.
        let mut parameters = serde_json::json!({ "vendor": "vidu" });
        parameters["resolution"] = serde_json::json!("2K");
        let outcome = provider
            .dispatch(
                &sample_record("text_to_image"),
                &command("vidu/viduq2", Some(parameters)),
                &context(),
            )
            .await
            .expect("vidu text-to-image dispatch succeeds");

        let request = gateway
            .last_vidu_image_request
            .lock()
            .unwrap()
            .clone()
            .expect("vidu request captured");
        assert_eq!(request.model, "viduq2");
        assert_eq!(request.images, None);
        assert_eq!(request.resolution.as_deref(), Some("2K"));
        assert_eq!(outcome.record.status, GenerationStatus::Running);
    }

    #[tokio::test]
    async fn volcengine_forwards_size_seed_references_and_counts_usage() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.volcengine_image_response.lock().unwrap() = Some(
            serde_json::from_str(
                r#"{
                    "data": [ { "url": "https://cdn.example/seedream.png" } ],
                    "usage": { "generated_images": 1, "total_tokens": 1200 }
                }"#,
            )
            .expect("volcengine response fixture"),
        );
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut parameters = reference_parameters(serde_json::json!([
            { "url": "https://cdn.example/ref.png" }
        ]));
        parameters["vendor"] = serde_json::json!("jimeng");
        parameters["background"] = serde_json::json!("transparent");
        parameters["outputFormat"] = serde_json::json!("png");
        parameters["watermark"] = serde_json::json!(true);
        let outcome = provider
            .dispatch(
                &sample_record("text_to_image"),
                &command("jimeng/doubao-seedream-4-0-250828", Some(parameters)),
                &context(),
            )
            .await
            .expect("volcengine dispatch succeeds");

        let request = gateway
            .last_volcengine_image_request
            .lock()
            .unwrap()
            .clone()
            .expect("volcengine request captured");
        assert_eq!(request.model, "doubao-seedream-4-0-250828");
        assert_eq!(
            request.image,
            Some(vec!["https://cdn.example/ref.png".to_string()])
        );
        assert_eq!(request.size.as_deref(), Some("1024x1024"));
        assert_eq!(request.response_format.as_deref(), Some("url"));
        assert_eq!(request.background.as_deref(), Some("transparent"));
        assert_eq!(request.output_format.as_deref(), Some("png"));
        assert_eq!(request.sequential_image_generation.as_deref(), Some("auto"));
        assert_eq!(
            request
                .sequential_image_generation_options
                .as_ref()
                .and_then(|options| options.get("max_images")),
            Some(&2)
        );
        assert_eq!(request.watermark, Some(true));
        assert_eq!(request.seed, None, "no seed supplied by the fixture");
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            outcome.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("https://cdn.example/seedream.png")
        );
        let usage = outcome.usage.expect("volcengine usage is reported");
        assert_eq!(usage.image_count, 1);
        assert_eq!(usage.input_tokens, 1200);
    }

    #[tokio::test]
    async fn volcengine_base64_image_response_becomes_a_data_uri() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.volcengine_image_response.lock().unwrap() = Some(
            serde_json::from_str(
                r#"{
                    "data": [
                        { "b64_json": "aW1hZ2U=", "output_format": "jpeg" }
                    ],
                    "usage": { "generated_images": 1, "total_tokens": 1200 }
                }"#,
            )
            .expect("volcengine base64 response fixture"),
        );
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut parameters = reference_parameters(serde_json::json!([]));
        parameters["vendor"] = serde_json::json!("volcengine");
        parameters["responseFormat"] = serde_json::json!("b64_json");
        parameters["outputFormat"] = serde_json::json!("jpeg");
        let outcome = provider
            .dispatch(
                &sample_record("text_to_image"),
                &command("volcengine/doubao-seedream-4-0-250828", Some(parameters)),
                &context(),
            )
            .await
            .expect("volcengine base64 dispatch succeeds");

        let request = gateway
            .last_volcengine_image_request
            .lock()
            .unwrap()
            .clone()
            .expect("volcengine request captured");
        assert_eq!(request.response_format.as_deref(), Some("b64_json"));
        assert_eq!(
            outcome.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("data:image/jpeg;base64,aW1hZ2U=")
        );
        assert_eq!(outcome.usage.unwrap().image_count, 1);
    }

    #[tokio::test]
    async fn nano_banana_forwards_sample_count_and_aspect_ratio() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.gemini_image_generation.lock().unwrap() =
            Some(crate::gateway::GeminiImageGenerationResponse {
                predictions: vec![crate::gateway::GeminiImagePrediction {
                    url: Some("https://cdn.example/gemini.png".to_string()),
                    ..crate::gateway::GeminiImagePrediction::default()
                }],
                error: None,
            });
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");

        let mut parameters = reference_parameters(serde_json::json!([]));
        parameters["vendor"] = serde_json::json!("google");
        let outcome = provider
            .dispatch(
                &sample_record("text_to_image"),
                &command("google/gemini-2.5-flash-image", Some(parameters)),
                &context(),
            )
            .await
            .expect("gemini dispatch succeeds");

        let (model, request) = gateway
            .last_gemini_image_request
            .lock()
            .unwrap()
            .clone()
            .expect("gemini request captured");
        assert_eq!(model, "gemini-2.5-flash-image");
        let parameters = request.parameters.expect("gemini parameters forwarded");
        assert_eq!(parameters.sample_count, Some(2));
        assert_eq!(parameters.aspect_ratio.as_deref(), Some("1:1"));
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            outcome.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("https://cdn.example/gemini.png")
        );
    }

    #[tokio::test]
    async fn vidu_image_retrieve_pends_then_collects_successful_creations() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.vidu_image_creations.lock().unwrap() = Some(ViduTaskCreationsResponse {
            state: Some("processing".to_string()),
            task_id: Some("vidu-image-1".to_string()),
            ..Default::default()
        });
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut record = sample_record("text_to_image");
        record.source_provider = Some("vidu".to_string());
        record.source_job_id = Some("vidu-image-1".to_string());
        record.status = GenerationStatus::Running;

        let pending = provider
            .retrieve(&record, &context())
            .await
            .expect("vidu image retrieve succeeds")
            .expect("vidu image retrieve produces an outcome");
        assert_eq!(pending.record.status, GenerationStatus::Running);
        assert!(pending.results.is_empty());
        assert_eq!(
            pending.record.source_job_id.as_deref(),
            Some("vidu-image-1"),
            "a pending query must keep polling the same task"
        );
        assert_eq!(
            gateway
                .last_vidu_image_retrieve_task_id
                .lock()
                .unwrap()
                .as_deref(),
            Some("vidu-image-1")
        );

        *gateway.vidu_image_creations.lock().unwrap() = Some(ViduTaskCreationsResponse {
            state: Some("success".to_string()),
            task_id: Some("vidu-image-1".to_string()),
            creations: Some(vec![
                ViduCreation {
                    image_url: Some("https://cdn.example/vidu-image.png".to_string()),
                    ..Default::default()
                },
                ViduCreation {
                    uri: Some("https://cdn.example/vidu-image-uri.png".to_string()),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        });
        let done = provider
            .retrieve(&record, &context())
            .await
            .expect("vidu image retrieve succeeds")
            .expect("vidu image retrieve produces an outcome");
        assert_eq!(done.record.status, GenerationStatus::Succeeded);
        assert_eq!(done.results.len(), 2);
        let urls: Vec<&str> = done
            .results
            .iter()
            .filter_map(|result| {
                result
                    .resource_snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.url.as_deref())
            })
            .collect();
        assert!(urls.contains(&"https://cdn.example/vidu-image.png"));
        assert!(urls.contains(&"https://cdn.example/vidu-image-uri.png"));
    }

    #[tokio::test]
    async fn vidu_image_retrieve_maps_failed_canceled_and_empty_success() {
        let gateway = Arc::new(ScriptedGateway::default());
        let provider = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut record = sample_record("text_to_image");
        record.source_provider = Some("vidu".to_string());
        record.source_job_id = Some("vidu-image-2".to_string());
        record.status = GenerationStatus::Running;

        *gateway.vidu_image_creations.lock().unwrap() = Some(ViduTaskCreationsResponse {
            state: Some("failed".to_string()),
            err_code: Some("invalid_parameter".to_string()),
            task_id: Some("vidu-image-2".to_string()),
            ..Default::default()
        });
        let failed = provider
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("vidu image retrieve produces an outcome");
        assert_eq!(failed.record.status, GenerationStatus::Failed);
        assert!(failed
            .timeline_events
            .iter()
            .filter_map(|event| event.message.as_deref())
            .any(|message| message.contains("invalid_parameter")));

        *gateway.vidu_image_creations.lock().unwrap() = Some(ViduTaskCreationsResponse {
            state: Some("cancelled".to_string()),
            task_id: Some("vidu-image-2".to_string()),
            ..Default::default()
        });
        let canceled = provider
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("vidu image retrieve produces an outcome");
        assert_eq!(canceled.record.status, GenerationStatus::Canceled);

        *gateway.vidu_image_creations.lock().unwrap() = Some(ViduTaskCreationsResponse {
            state: Some("success".to_string()),
            task_id: Some("vidu-image-2".to_string()),
            ..Default::default()
        });
        let empty = provider
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("vidu image retrieve produces an outcome");
        assert_eq!(
            empty.record.status,
            GenerationStatus::Failed,
            "a terminal success without media must not look like a completed image"
        );
        assert!(empty.results.is_empty());
    }
}
