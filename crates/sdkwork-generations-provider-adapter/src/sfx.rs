//! Sound effect provider adapter.
//!
//! Sound effects are vendor-unified like image generation: one adapter
//! dispatching to per-vendor surfaces. Four vendor surfaces are wired:
//!
//! - **ElevenLabs** `/v1/sound-generation` — synchronous, answers an audio URL.
//! - **Kling** `/v1/audio/text-to-audio` — asynchronous, polled through
//!   `/v1/audio/text-to-audio/{task_id}`.
//! - **Vidu** `/ent/v2/text2audio` — asynchronous, polled through the shared
//!   `/ent/v2/tasks/{task_id}/creations` surface.
//! - **Stability AI** `/v2beta/audio/stable-audio-2/text-to-audio` — synchronous,
//!   answers audio bytes.
//!
//! A vendor whose create answers a task id must persist it (`source_job_id`) so
//! `retrieve` can poll the same surface; a vendor that answers media inline
//! settles at dispatch. Both shapes are handled here instead of assuming one.

use std::sync::Arc;

use async_trait::async_trait;
use cloudrouter_open_sdk::models::{
    ElevenLabsSoundGenerationRequest, KlingSoundGenerationRequest, StabilityAudioRequest,
    ViduTextToAudioRequest,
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

use crate::gateway::{KlingAudioTaskEnvelope, MediaSdkGateway};
use crate::vendor::{resolve_vendor, GenerationCommandInputs, VendorSelection};
use crate::{
    canceled_outcome, failed_outcome, pending_outcome, status_from_vendor, succeeded_outcome,
    task_event, with_resolved_vendor,
};

/// Default ElevenLabs sound-effect model id.
const DEFAULT_SOUND_EFFECT_MODEL: &str = "eleven_audio_v2";
/// Default ElevenLabs output format for generated sound effects.
const DEFAULT_SOUND_OUTPUT_FORMAT: &str = "mp3_44100_128";
/// Default Kling sound-effect duration in seconds (Kling requires 3.0-10.0).
const DEFAULT_KLING_SOUND_DURATION: f64 = 5.0;
/// Default Vidu audio model id.
const DEFAULT_VIDU_AUDIO_MODEL: &str = "audio1.0";
/// Default Stability AI audio model id.
const DEFAULT_STABILITY_AUDIO_MODEL: &str = "stable-audio-2";

/// Sound effect generation provider dispatching through the media gateway.
pub struct SoundEffectGenerationProviderAdapter {
    gateway: Arc<dyn MediaSdkGateway>,
    default_vendor: String,
}

impl SoundEffectGenerationProviderAdapter {
    /// Create a sound effect provider bound to a media gateway.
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
impl GenerationProvider for SoundEffectGenerationProviderAdapter {
    fn modality(&self) -> GenerationModality {
        GenerationModality::Sfx
    }

    fn operation_types(&self) -> Vec<&str> {
        vec!["sound_effects"]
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
        // Persist the resolved vendor so the retrieve path polls the surface
        // that created the task.
        let record = with_resolved_vendor(record, &selection.vendor);
        match selection.vendor.as_str() {
            "elevenlabs" => {
                self::surfaces::dispatch_elevenlabs(provider, &record, &selection, &inputs).await
            }
            "kling" => self::surfaces::dispatch_kling(provider, &record, &inputs).await,
            "vidu" => self::surfaces::dispatch_vidu(provider, &record, &inputs).await,
            "stability_ai" => {
                self::surfaces::dispatch_stability_ai(provider, &record, &inputs).await
            }
            other => Err(GenerationsError::Provider(format!(
                "sound effect vendor {other:?} is not supported by the generations provider adapter"
            ))),
        }
    }

    async fn retrieve(
        &self,
        record: &GenerationRecord,
        context: &GenerationsRequestContext,
    ) -> Result<Option<GenerationDispatchOutcome>, GenerationsError> {
        // Polling carries the same caller identity as dispatch: without the
        // binding a deployment without a service API key polls the open-api
        // query endpoint unauthenticated and every task looks stuck.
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
            .filter(|value| !value.trim().is_empty())
        else {
            return Ok(None);
        };
        let inputs = GenerationCommandInputs::default();
        match record.source_provider.as_deref().unwrap_or_default() {
            "kling" => {
                let task = provider
                    .gateway
                    .kling_retrieve_text_to_audio(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                Ok(Some(kling_audio_outcome(record, &inputs, &task)))
            }
            "vidu" => {
                let task = provider
                    .gateway
                    .vidu_retrieve_audio_creations(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                let err_code = task
                    .err_code
                    .as_deref()
                    .map(str::trim)
                    .filter(|code| !code.is_empty());
                Ok(Some(match status_from_vendor(task.state.as_deref()) {
                    GenerationStatus::Succeeded => {
                        let results = vidu_audio_results(record, &task);
                        if results.is_empty() {
                            failed_outcome(record, "vidu audio task finished without media")
                        } else {
                            let mut usage = GenerationUsage::new("vidu");
                            // The retrieve path has no original command; Vidu
                            // echoes the task duration, so meter that instead of
                            // guessing from an empty input set.
                            usage.audio_seconds = task
                                .duration
                                .map(|seconds| seconds as f64)
                                .unwrap_or_default();
                            succeeded_outcome(record, results, Some(usage), Vec::new())
                        }
                    }
                    GenerationStatus::Failed => failed_outcome(
                        record,
                        &crate::vendor_failure_message("vidu audio task failed", err_code),
                    ),
                    GenerationStatus::Canceled => canceled_outcome(record),
                    _ if err_code.is_some() => failed_outcome(
                        record,
                        &crate::vendor_failure_message("vidu audio task failed", err_code),
                    ),
                    _ => pending_outcome(record, task_id, Vec::new()),
                }))
            }
            _ => Ok(None),
        }
    }
}

/// Vendor surfaces for sound effect generation, split out of the trait impl.
mod surfaces {
    use super::*;

    pub(super) async fn dispatch_elevenlabs(
        adapter: &SoundEffectGenerationProviderAdapter,
        record: &GenerationRecord,
        _selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        let output_format = inputs
            .response_format
            .clone()
            .unwrap_or_else(|| DEFAULT_SOUND_OUTPUT_FORMAT.to_string());
        let request = ElevenLabsSoundGenerationRequest {
            model_id: Some(model_or_default(inputs, DEFAULT_SOUND_EFFECT_MODEL)),
            text: inputs.prompt.clone(),
            duration_seconds: inputs.duration_seconds,
            prompt_influence: inputs.cfg_scale,
            r#loop: inputs.loop_enabled,
        };
        let response = adapter
            .gateway
            .elevenlabs_create_sound_generation(&request, Some(&output_format))
            .await
            .map_err(crate::media_sdk_error)?;

        let url = response
            .audio_url
            .clone()
            .or_else(|| response.url.clone())
            .or_else(|| {
                response
                    .audio
                    .as_ref()
                    .and_then(|audio| audio.get("url"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            });
        let Some(url) = url.filter(|value| !value.trim().is_empty()) else {
            return Err(GenerationsError::Provider(
                "elevenlabs sound generation returned no audio location".to_string(),
            ));
        };

        let mime = audio_mime_from_output_format(Some(output_format.as_str()));
        let mut usage = GenerationUsage::new("elevenlabs");
        usage.model = Some(model_or_default(inputs, DEFAULT_SOUND_EFFECT_MODEL));
        usage.audio_seconds = inputs.duration_seconds.unwrap_or_default();

        Ok(succeeded_outcome(
            record,
            vec![sound_effect_result(
                record,
                &url,
                mime,
                inputs.duration_seconds,
            )],
            Some(usage),
            Vec::new(),
        ))
    }

    /// Kling text-to-sound-effect. The create answers a task id; the render is
    /// read back from `GET /v1/audio/text-to-audio/{task_id}`. A create that
    /// answers no task id fails instead of stalling in `running`.
    pub(super) async fn dispatch_kling(
        adapter: &SoundEffectGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        let duration = inputs
            .duration_seconds
            .filter(|value| *value > 0.0)
            .unwrap_or(DEFAULT_KLING_SOUND_DURATION);
        let request = KlingSoundGenerationRequest {
            callback_url: None,
            duration,
            external_task_id: None,
            prompt: inputs.prompt.clone(),
        };
        let task = adapter
            .gateway
            .kling_create_text_to_audio(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        // A pending create without a task id can never be polled: fail the
        // command instead of persisting a `running` record nobody can settle.
        // A create that already reports a terminal state is settled below.
        let create_status = status_from_vendor(
            task.data
                .as_ref()
                .and_then(|data| data.task_status.as_deref()),
        );
        let has_task_id = task
            .data
            .as_ref()
            .and_then(|data| data.task_id.as_deref())
            .is_some_and(|value| !value.trim().is_empty());
        if !has_task_id
            && !matches!(
                create_status,
                GenerationStatus::Succeeded | GenerationStatus::Failed | GenerationStatus::Canceled
            )
        {
            return Err(GenerationsError::Provider(
                "kling audio task response is missing task_id".to_string(),
            ));
        }
        let outcome = kling_audio_outcome(record, inputs, &task);
        if matches!(
            outcome.record.status,
            GenerationStatus::Failed | GenerationStatus::Canceled
        ) {
            // A create that already reports a terminal state settles directly;
            // returning it keeps the failure detail instead of retrying it.
            return Ok(outcome);
        }
        if outcome.record.source_job_id.is_none() {
            return Err(GenerationsError::Provider(
                "kling audio task response is missing task_id".to_string(),
            ));
        }
        Ok(outcome)
    }

    /// Vidu text-to-audio. Like the Vidu video/image surfaces this answers a
    /// task id and is polled through `/ent/v2/tasks/{task_id}/creations`.
    pub(super) async fn dispatch_vidu(
        adapter: &SoundEffectGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        let request = ViduTextToAudioRequest {
            bgm: None,
            callback_url: None,
            duration: inputs.duration_seconds.filter(|value| *value > 0.0),
            model: model_or_default(inputs, DEFAULT_VIDU_AUDIO_MODEL),
            off_peak: None,
            payload: None,
            prompt: inputs.prompt.clone(),
            seed: inputs.seed,
        };
        let task = adapter
            .gateway
            .vidu_create_text_to_audio(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        let Some(task_id) = task
            .task_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        else {
            return Err(GenerationsError::Provider(
                "vidu audio task response is missing task_id".to_string(),
            ));
        };
        Ok(pending_outcome(
            record,
            task_id,
            vec![task_event(record, task_id)],
        ))
    }

    /// Stability AI Stable Audio is synchronous and answers audio bytes, which
    /// are surfaced as a data URI so the result keeps a renderable locator.
    pub(super) async fn dispatch_stability_ai(
        adapter: &SoundEffectGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        let output_format = inputs
            .audio_format
            .clone()
            .or_else(|| inputs.response_format.clone());
        let model = stability_audio_model(&model_or_default(inputs, DEFAULT_STABILITY_AUDIO_MODEL));
        let request = StabilityAudioRequest {
            cfg_scale: inputs.cfg_scale,
            duration: inputs.duration_seconds.filter(|value| *value > 0.0),
            model: Some(model.clone()),
            output_format: output_format.clone(),
            prompt: inputs.prompt.clone(),
            seed: inputs.seed,
            steps: None,
        };
        let bytes = adapter
            .gateway
            .stability_create_audio(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        if bytes.is_empty() {
            return Err(GenerationsError::Provider(
                "stability audio generation returned no audio bytes".to_string(),
            ));
        }
        let mime = audio_mime_from_output_format(output_format.as_deref());
        let mut usage = GenerationUsage::new("stability_ai");
        usage.model = Some(model);
        usage.audio_seconds = inputs.duration_seconds.unwrap_or_default();
        Ok(succeeded_outcome(
            record,
            vec![sound_effect_result(
                record,
                &data_uri(&bytes, mime),
                mime,
                inputs.duration_seconds,
            )],
            Some(usage),
            Vec::new(),
        ))
    }
}

/// Map a Kling audio task envelope onto a dispatch outcome.
///
/// The envelope is `{ code, message, data: { task_id, task_status,
/// task_status_msg, task_result: { audios: [...] } } }`; `code != 0` is a
/// business failure even when the HTTP call succeeded.
fn kling_audio_outcome(
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
    task: &KlingAudioTaskEnvelope,
) -> GenerationDispatchOutcome {
    let data = task.data.as_ref();
    let task_id = data
        .and_then(|data| data.task_id.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let status = data.and_then(|data| data.task_status.as_deref());
    let failure_message = data
        .and_then(|data| data.task_status_msg.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| task.message.clone());
    let business_failed = task.code.is_some_and(|code| code != 0);
    let media = kling_audio_media(task);

    if business_failed && media.is_empty() {
        return failed_outcome(
            record,
            failure_message
                .as_deref()
                .unwrap_or("kling audio task failed"),
        );
    }
    match status_from_vendor(status) {
        GenerationStatus::Succeeded => {
            if media.is_empty() {
                return failed_outcome(record, "kling audio task finished without media");
            }
            let results = media
                .iter()
                .map(|url| sound_effect_result(record, url, "audio/mpeg", None))
                .collect();
            let mut usage = GenerationUsage::new("kling");
            usage.model = Some(inputs.model.clone()).filter(|value| !value.is_empty());
            // Kling's task result does not echo a rendered duration; never
            // invent one on retrieve (dispatch still meters the requested
            // duration when a create settles synchronously).
            usage.audio_seconds = inputs.duration_seconds.unwrap_or(0.0);
            succeeded_outcome(record, results, Some(usage), Vec::new())
        }
        GenerationStatus::Failed => failed_outcome(
            record,
            failure_message
                .as_deref()
                .unwrap_or("kling audio task failed"),
        ),
        GenerationStatus::Canceled => canceled_outcome(record),
        _ => match task_id {
            Some(task_id) => pending_outcome(record, &task_id, vec![task_event(record, &task_id)]),
            // A pending envelope without a task id can never be polled; surface
            // the contract violation instead of a stuck running record.
            None => failed_outcome(record, "kling audio task response is missing task_id"),
        },
    }
}

/// Extract renderable audio URLs from a Kling audio task envelope.
///
/// Kling returns the render under `data.task_result.audios[]` (each entry
/// carries `url`/`audio_url`). The nested result is why the adapter owns this
/// envelope instead of the generated SDK model, whose `data` is a flat string
/// map and would drop `task_result` entirely.
fn kling_audio_media(task: &KlingAudioTaskEnvelope) -> Vec<String> {
    let Some(audios) = task
        .data
        .as_ref()
        .and_then(|data| data.task_result.as_ref())
        .and_then(|result| result.audios.as_ref())
    else {
        return Vec::new();
    };
    let mut media = Vec::new();
    for audio in audios {
        let url = audio
            .url
            .as_deref()
            .or(audio.audio_url.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(url) = url {
            if !media.iter().any(|entry: &String| entry == url) {
                media.push(url.to_string());
            }
        }
    }
    media
}

/// Build the audio results of a Vidu task-creations response.
fn vidu_audio_results(
    record: &GenerationRecord,
    task: &cloudrouter_open_sdk::models::ViduTaskCreationsResponse,
) -> Vec<GenerationResult> {
    task.creations
        .iter()
        .flatten()
        .filter_map(|creation| {
            creation
                .audio_url
                .clone()
                .or_else(|| creation.url.clone())
                .or_else(|| creation.uri.clone())
        })
        .map(|url| {
            sound_effect_result(
                record,
                &url,
                "audio/mpeg",
                task.duration.map(|seconds| seconds as f64),
            )
        })
        .collect()
}

fn data_uri(bytes: &[u8], mime: &str) -> String {
    use base64::Engine as _;
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// Map an output format (`mp3_44100_128`, `wav_44100`, `wav`, ...) onto the
/// audio content type.
fn audio_mime_from_output_format(output_format: Option<&str>) -> &'static str {
    match output_format
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some(format) if format.starts_with("wav") => "audio/wav",
        Some(format) if format.starts_with("ogg") => "audio/ogg",
        Some(format) if format.starts_with("aac") => "audio/aac",
        Some(format) if format.starts_with("flac") => "audio/flac",
        Some(format) if format.starts_with("pcm") => "audio/pcm",
        // mp3_* and anything unrecognized default to the mp3 container.
        _ => "audio/mpeg",
    }
}

fn sound_effect_result(
    record: &GenerationRecord,
    url: &str,
    mime: &str,
    duration_seconds: Option<f64>,
) -> GenerationResult {
    GenerationResult {
        id: format!("{}:sfx-{}", record.id, uuid::Uuid::new_v4()),
        generation_id: record.id.clone(),
        result_type: "sound_effect".to_string(),
        drive_space_id: None,
        drive_node_id: None,
        drive_uri: None,
        resource_snapshot: Some(MediaResource {
            media_resource_id: None,
            kind: Some("audio".to_string()),
            source: Some("generated".to_string()),
            url: Some(url.to_string()),
            public_url: Some(url.to_string()),
            uri: Some(url.to_string()),
            media_type: Some("sfx".to_string()),
            content_type: Some(mime.to_string()),
            width: None,
            height: None,
            duration_ms: duration_seconds.map(|seconds| (seconds * 1000.0) as i64),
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

/// Map a catalog Stability audio model onto the wire enum.
///
/// The catalog spells the sound-effect tier `stable-audio-2.5-sfx`, while the
/// Stable Audio endpoint accepts only `stable-audio-2` or `stable-audio-2.5`
/// (the SFX tier is selected by the prompt, not by a separate wire model).
fn stability_audio_model(model: &str) -> String {
    let trimmed = model.trim();
    let trimmed = trimmed.strip_suffix("-sfx").unwrap_or(trimmed);
    match trimmed {
        "stable-audio-2" => "stable-audio-2".to_string(),
        "stable-audio-2.5" => "stable-audio-2.5".to_string(),
        _ if trimmed.contains("2.5") => "stable-audio-2.5".to_string(),
        _ => DEFAULT_STABILITY_AUDIO_MODEL.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cloudrouter_open_sdk::models::ElevenLabsSoundGenerationResponse;
    use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
    use sdkwork_intelligence_generations_service::domain::models::{
        CreateGenerationCommandRequest, GenerationModality, GenerationRecord, GenerationStatus,
    };
    use sdkwork_intelligence_generations_service::ports::GenerationProvider;

    use crate::gateway::test_support::ScriptedGateway;

    use super::*;

    fn sample_record() -> GenerationRecord {
        GenerationRecord {
            conversation_id: None,
            id: "gen-1".to_string(),
            tenant_id: "tenant-1".to_string(),
            organization_id: None,
            user_id: "user-1".to_string(),
            modality: GenerationModality::Sfx,
            operation_type: "sound_effects".to_string(),
            source_provider: None,
            source_job_id: None,
            prompt_preview: Some("thunder roll".to_string()),
            status: GenerationStatus::Queued,
            favorite: false,
            result_count: 0,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    fn sfx_command(vendor: &str, parameters: serde_json::Value) -> CreateGenerationCommandRequest {
        let mut parameters = parameters;
        if let Some(object) = parameters.as_object_mut() {
            object.insert("vendor".to_string(), serde_json::json!(vendor));
        } else {
            parameters = serde_json::json!({ "vendor": vendor });
        }
        CreateGenerationCommandRequest {
            conversation_id: None,
            tenant_id: "tenant-1".to_string(),
            organization_id: None,
            prompt: "thunder roll".to_string(),
            model: None,
            input_asset_ids: None,
            parameters: Some(parameters),
        }
    }

    fn context() -> GenerationsRequestContext {
        GenerationsRequestContext::from_parts(
            "tenant-1".to_string(),
            "user-1".to_string(),
            "trace-1".to_string(),
        )
    }

    fn pending_record(vendor: &str, task_id: &str) -> GenerationRecord {
        let mut record = sample_record();
        record.status = GenerationStatus::Running;
        record.source_provider = Some(vendor.to_string());
        record.source_job_id = Some(task_id.to_string());
        record
    }

    #[tokio::test]
    async fn sfx_elevenlabs_dispatch_maps_request_and_default_mime() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.elevenlabs_sound_generation.lock().unwrap() =
            Some(ElevenLabsSoundGenerationResponse {
                audio_url: Some("https://cdn.example/thunder.mp3".to_string()),
                ..Default::default()
            });
        let adapter = SoundEffectGenerationProviderAdapter::new(gateway.clone(), "elevenlabs");
        let outcome = adapter
            .dispatch(
                &sample_record(),
                &sfx_command(
                    "elevenlabs",
                    // The creative picker sends these under `generationConfig`,
                    // which is where `loop` is read from.
                    serde_json::json!({
                        "generationConfig": {
                            "durationSeconds": 3.5,
                            "promptInfluence": 0.6,
                            "loop": true
                        }
                    }),
                ),
                &context(),
            )
            .await
            .expect("sfx dispatch must succeed");
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            outcome.record.source_provider.as_deref(),
            Some("elevenlabs")
        );
        let request = gateway
            .last_elevenlabs_sound_request
            .lock()
            .unwrap()
            .clone()
            .expect("elevenlabs sound request captured");
        assert_eq!(request.duration_seconds, Some(3.5));
        assert_eq!(request.r#loop, Some(true));
        assert_eq!(request.prompt_influence, Some(0.6));
        let snapshot = outcome.results[0].resource_snapshot.as_ref().unwrap();
        assert_eq!(snapshot.content_type.as_deref(), Some("audio/mpeg"));
        assert_eq!(snapshot.duration_ms, Some(3500));
        assert_eq!(outcome.usage.as_ref().unwrap().audio_seconds, 3.5);
    }

    #[tokio::test]
    async fn sfx_elevenlabs_wav_output_format_maps_wav_mime() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.elevenlabs_sound_generation.lock().unwrap() =
            Some(ElevenLabsSoundGenerationResponse {
                audio_url: Some("https://cdn.example/thunder.wav".to_string()),
                ..Default::default()
            });
        let adapter = SoundEffectGenerationProviderAdapter::new(gateway.clone(), "elevenlabs");
        let outcome = adapter
            .dispatch(
                &sample_record(),
                &sfx_command(
                    "elevenlabs",
                    serde_json::json!({"responseFormat": "wav_44100"}),
                ),
                &context(),
            )
            .await
            .expect("sfx dispatch must succeed");
        let snapshot = outcome.results[0].resource_snapshot.as_ref().unwrap();
        assert_eq!(snapshot.content_type.as_deref(), Some("audio/wav"));
    }

    #[tokio::test]
    async fn sfx_rejects_unknown_vendor() {
        let gateway = Arc::new(ScriptedGateway::default());
        let adapter = SoundEffectGenerationProviderAdapter::new(gateway, "elevenlabs");
        let error = adapter
            .dispatch(
                &sample_record(),
                &sfx_command("openai", serde_json::json!({})),
                &context(),
            )
            .await
            .expect_err("unknown sfx vendor must be rejected");
        assert!(error.to_string().contains("not supported"));
    }

    #[tokio::test]
    async fn sfx_kling_create_persists_task_id_and_query_settles_with_media() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.kling_audio_create_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "code": 0,
                // Kling includes a top-level request trace id; only
                // data.task_id is the task the poll path addresses.
                "request_id": "kling-request-trace",
                "data": { "task_id": "kling-audio-1", "task_status": "submitted" }
            }))
            .expect("kling audio create fixture"),
        );
        let adapter = SoundEffectGenerationProviderAdapter::new(gateway.clone(), "elevenlabs");
        let outcome = adapter
            .dispatch(
                &sample_record(),
                &sfx_command("kling", serde_json::json!({ "durationSeconds": 6.0 })),
                &context(),
            )
            .await
            .expect("kling sfx create must succeed");
        assert_eq!(outcome.record.status, GenerationStatus::Running);
        assert_eq!(
            outcome.record.source_job_id.as_deref(),
            Some("kling-audio-1")
        );
        assert_eq!(outcome.record.source_provider.as_deref(), Some("kling"));
        let request = gateway
            .last_kling_audio_create_request
            .lock()
            .unwrap()
            .clone()
            .expect("kling audio request captured");
        assert_eq!(request.duration, 6.0);
        assert_eq!(request.prompt, "thunder roll");

        // Query: succeeded with a rendered audio URL.
        *gateway.kling_audio_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "code": 0,
                "data": {
                    "task_id": "kling-audio-1",
                    "task_status": "succeed",
                    "task_result": { "audios": [{ "url": "https://cdn.example/kling.mp3" }] }
                }
            }))
            .expect("kling audio query fixture"),
        );
        let settled = adapter
            .retrieve(&pending_record("kling", "kling-audio-1"), &context())
            .await
            .expect("kling sfx retrieve must succeed")
            .expect("kling sfx retrieve must produce an outcome");
        assert_eq!(settled.record.status, GenerationStatus::Succeeded);
        assert_eq!(settled.results.len(), 1);
        assert_eq!(
            settled.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("https://cdn.example/kling.mp3")
        );
        assert_eq!(
            gateway
                .last_kling_audio_retrieve_task_id
                .lock()
                .unwrap()
                .as_deref(),
            Some("kling-audio-1")
        );
    }

    #[tokio::test]
    async fn sfx_kling_query_maps_failure_and_missing_media() {
        let gateway = Arc::new(ScriptedGateway::default());
        let adapter = SoundEffectGenerationProviderAdapter::new(gateway.clone(), "elevenlabs");

        *gateway.kling_audio_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "code": 0,
                "data": {
                    "task_id": "kling-audio-1",
                    "task_status": "failed",
                    "task_status_msg": "prompt rejected"
                }
            }))
            .expect("kling audio failure fixture"),
        );
        let failed = adapter
            .retrieve(&pending_record("kling", "kling-audio-1"), &context())
            .await
            .expect("retrieve")
            .expect("outcome");
        assert_eq!(failed.record.status, GenerationStatus::Failed);
        assert!(failed.results.is_empty());

        // A terminal success without media must fail rather than report an
        // empty success.
        *gateway.kling_audio_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "code": 0,
                "data": { "task_id": "kling-audio-1", "task_status": "succeed" }
            }))
            .expect("kling audio empty fixture"),
        );
        let empty = adapter
            .retrieve(&pending_record("kling", "kling-audio-1"), &context())
            .await
            .expect("retrieve")
            .expect("outcome");
        assert_eq!(empty.record.status, GenerationStatus::Failed);
    }

    #[tokio::test]
    async fn sfx_kling_create_without_a_task_id_fails_instead_of_stalling() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.kling_audio_create_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "code": 0,
                "data": { "task_status": "submitted" }
            }))
            .expect("kling audio fixture"),
        );
        let adapter = SoundEffectGenerationProviderAdapter::new(gateway, "elevenlabs");
        let error = adapter
            .dispatch(
                &sample_record(),
                &sfx_command("kling", serde_json::json!({})),
                &context(),
            )
            .await
            .expect_err("a kling create without a task id must fail");
        assert!(error.to_string().contains("task_id"), "got: {error}");
    }

    #[tokio::test]
    async fn sfx_vidu_create_persists_task_id_and_query_settles_with_audio() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.vidu_audio_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "task_id": "vidu-audio-1",
                "state": "created"
            }))
            .expect("vidu audio fixture"),
        );
        let adapter = SoundEffectGenerationProviderAdapter::new(gateway.clone(), "elevenlabs");
        let outcome = adapter
            .dispatch(
                &sample_record(),
                &sfx_command("vidu", serde_json::json!({ "durationSeconds": 4.0 })),
                &context(),
            )
            .await
            .expect("vidu sfx create must succeed");
        assert_eq!(outcome.record.status, GenerationStatus::Running);
        assert_eq!(
            outcome.record.source_job_id.as_deref(),
            Some("vidu-audio-1")
        );
        let request = gateway
            .last_vidu_audio_request
            .lock()
            .unwrap()
            .clone()
            .expect("vidu audio request captured");
        assert_eq!(request.model, "audio1.0");
        assert_eq!(request.duration, Some(4.0));

        *gateway.vidu_video_creations.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "state": "success",
                "creations": [{ "audio_url": "https://cdn.example/vidu.mp3" }]
            }))
            .expect("vidu audio creations fixture"),
        );
        let settled = adapter
            .retrieve(&pending_record("vidu", "vidu-audio-1"), &context())
            .await
            .expect("vidu sfx retrieve must succeed")
            .expect("vidu sfx retrieve must produce an outcome");
        assert_eq!(settled.record.status, GenerationStatus::Succeeded);
        assert_eq!(settled.results.len(), 1);

        // A terminal success without media fails.
        *gateway.vidu_video_creations.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "state": "success",
                "creations": []
            }))
            .expect("vidu audio empty fixture"),
        );
        let empty = adapter
            .retrieve(&pending_record("vidu", "vidu-audio-1"), &context())
            .await
            .expect("retrieve")
            .expect("outcome");
        assert_eq!(empty.record.status, GenerationStatus::Failed);

        // A vendor failure carries the error code.
        *gateway.vidu_video_creations.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "state": "failed",
                "err_code": "invalid_parameter"
            }))
            .expect("vidu audio failure fixture"),
        );
        let failed = adapter
            .retrieve(&pending_record("vidu", "vidu-audio-1"), &context())
            .await
            .expect("retrieve")
            .expect("outcome");
        assert_eq!(failed.record.status, GenerationStatus::Failed);
    }

    #[tokio::test]
    async fn sfx_vidu_create_without_a_task_id_fails_instead_of_stalling() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.vidu_audio_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({ "state": "created" }))
                .expect("vidu audio fixture"),
        );
        let adapter = SoundEffectGenerationProviderAdapter::new(gateway, "elevenlabs");
        let error = adapter
            .dispatch(
                &sample_record(),
                &sfx_command("vidu", serde_json::json!({})),
                &context(),
            )
            .await
            .expect_err("a vidu create without a task id must fail");
        assert!(error.to_string().contains("task_id"), "got: {error}");
    }

    #[tokio::test]
    async fn sfx_stability_dispatch_returns_audio_bytes_as_a_data_uri() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.stability_audio_bytes.lock().unwrap() = Some(vec![1u8, 2, 3, 4]);
        let adapter = SoundEffectGenerationProviderAdapter::new(gateway.clone(), "elevenlabs");
        let outcome = adapter
            .dispatch(
                &sample_record(),
                &sfx_command(
                    "stability_ai",
                    serde_json::json!({ "durationSeconds": 8.0, "responseFormat": "wav" }),
                ),
                &context(),
            )
            .await
            .expect("stability sfx dispatch must succeed");
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            outcome.record.source_provider.as_deref(),
            Some("stability_ai")
        );
        let request = gateway
            .last_stability_audio_request
            .lock()
            .unwrap()
            .clone()
            .expect("stability audio request captured");
        assert_eq!(request.model.as_deref(), Some("stable-audio-2"));
        assert_eq!(request.duration, Some(8.0));
        assert_eq!(request.output_format.as_deref(), Some("wav"));
        let snapshot = outcome.results[0].resource_snapshot.as_ref().unwrap();
        assert_eq!(snapshot.content_type.as_deref(), Some("audio/wav"));
        assert!(snapshot
            .url
            .as_deref()
            .unwrap()
            .starts_with("data:audio/wav;base64,"));
    }

    #[tokio::test]
    async fn sfx_stability_empty_audio_bytes_fail_instead_of_reporting_success() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.stability_audio_bytes.lock().unwrap() = Some(Vec::new());
        let adapter = SoundEffectGenerationProviderAdapter::new(gateway, "elevenlabs");
        let error = adapter
            .dispatch(
                &sample_record(),
                &sfx_command("stability_ai", serde_json::json!({})),
                &context(),
            )
            .await
            .expect_err("empty audio bytes must fail");
        assert!(error.to_string().contains("no audio bytes"), "got: {error}");
    }
}
