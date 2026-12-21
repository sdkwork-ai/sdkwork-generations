//! Music generation vendor adapters.
//!
//! Music is vendor-unified like image generation: one adapter dispatching to
//! per-vendor surfaces: Suno and Mureka task-style generation (create + polled
//! retrieve), MiniMax synchronous URL music generation, and ElevenLabs
//! synchronous audio-bytes music generation.

use std::sync::Arc;

use async_trait::async_trait;
use cloudrouter_open_sdk::models::{
    ElevenLabsMusicGenerationRequest, MiniMaxMusicGenerationRequest, MurekaMusicGenerationRequest,
    StabilityAudioRequest, SunoMusicGenerationRequest,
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

use crate::gateway::MediaSdkGateway;
use crate::usage::usage_from_suno_task;
use crate::vendor::{resolve_vendor, GenerationCommandInputs, VendorSelection};
use crate::{
    canceled_outcome, failed_outcome, pending_outcome, record_outcome, status_from_vendor,
    succeeded_outcome, task_event, with_resolved_vendor,
};

/// Music generation provider dispatching through the media gateway.
pub struct MusicGenerationProviderAdapter {
    gateway: Arc<dyn MediaSdkGateway>,
    default_vendor: String,
}

impl MusicGenerationProviderAdapter {
    /// Create a music provider bound to a media gateway.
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
impl GenerationProvider for MusicGenerationProviderAdapter {
    fn modality(&self) -> GenerationModality {
        GenerationModality::Music
    }

    fn operation_types(&self) -> Vec<&str> {
        vec!["text_to_music", "lyrics_to_music"]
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
        // Persist the resolved vendor so the retrieve path polls with the
        // surface that created the task.
        let record = with_resolved_vendor(record, &selection.vendor);
        match selection.vendor.as_str() {
            "suno" => self::surfaces::dispatch_suno(provider, &record, &selection, &inputs).await,
            "minimax" => {
                self::surfaces::dispatch_minimax(provider, &record, &selection, &inputs).await
            }
            "elevenlabs" => {
                self::surfaces::dispatch_elevenlabs(provider, &record, &selection, &inputs).await
            }
            "mureka" => {
                self::surfaces::dispatch_mureka(provider, &record, &selection, &inputs).await
            }
            "stability_ai" => {
                self::surfaces::dispatch_stability_ai(provider, &record, &inputs).await
            }
            other => Err(GenerationsError::Provider(format!(
                "music vendor {other:?} is not supported by the generations provider adapter"
            ))),
        }
    }

    async fn retrieve(
        &self,
        record: &GenerationRecord,
        context: &GenerationsRequestContext,
    ) -> Result<Option<GenerationDispatchOutcome>, GenerationsError> {
        // A retrieval is the second half of a user-scoped provider call. Bind
        // the caller pair exactly like dispatch so the vendor query endpoint is
        // authenticated without a process-wide service API key.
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
        match record.source_provider.as_deref() {
            Some("suno") => {
                let task = provider
                    .gateway
                    .suno_retrieve_music_generation(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                let status = status_from_vendor(task.status.as_deref());
                match status {
                    GenerationStatus::Succeeded => {
                        let results = task
                            .tracks
                            .iter()
                            .flatten()
                            .filter_map(|track| {
                                track
                                    .audio_url
                                    .clone()
                                    .map(|url| music_result(record, &url, track.duration))
                            })
                            .collect::<Vec<_>>();
                        if results.is_empty() {
                            return Ok(Some(failed_outcome(
                                record,
                                "suno music task finished without tracks",
                            )));
                        }
                        let usage = usage_from_suno_task("suno", &inputs, &task);
                        Ok(Some(succeeded_outcome(
                            record,
                            results,
                            Some(usage),
                            Vec::new(),
                        )))
                    }
                    GenerationStatus::Failed => {
                        let detail = task
                            .error
                            .as_ref()
                            .map(crate::task_error_message)
                            .unwrap_or_else(|| "suno music task failed".to_string());
                        Ok(Some(failed_outcome(record, &detail)))
                    }
                    // A vendor-terminal cancellation is a settled outcome with
                    // its own timeline event; recording it as a bare status
                    // change left the timeline without the terminal reason and
                    // made a cancelled task indistinguishable from a stuck one.
                    GenerationStatus::Canceled => Ok(Some(canceled_outcome(record))),
                    _ => Ok(Some(record_outcome({
                        let mut running = record.clone();
                        running.status = status;
                        running
                    }))),
                }
            }
            Some("mureka") => {
                let task = provider
                    .gateway
                    .mureka_retrieve_music_generation(task_id)
                    .await
                    .map_err(crate::media_sdk_error)?;
                let status = status_from_vendor(task.status.as_deref());
                let vendor_error = task.error.as_ref().and_then(|fields| {
                    let mut pairs: Vec<String> = fields
                        .iter()
                        .map(|(key, value)| format!("{key}: {value}"))
                        .collect();
                    pairs.sort();
                    (!pairs.is_empty()).then(|| pairs.join("; "))
                });
                match status {
                    GenerationStatus::Succeeded => {
                        let Some(audio_url) = task
                            .audio_url
                            .as_deref()
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                        else {
                            return Ok(Some(failed_outcome(
                                record,
                                "mureka music task finished without audio",
                            )));
                        };
                        let duration = task.duration.map(|seconds| seconds as f64);
                        let result = music_result(record, audio_url, duration);
                        let mut usage = GenerationUsage::new("mureka");
                        usage.audio_seconds = duration.unwrap_or_default();
                        Ok(Some(succeeded_outcome(
                            record,
                            vec![result],
                            Some(usage),
                            Vec::new(),
                        )))
                    }
                    GenerationStatus::Failed => {
                        let detail =
                            vendor_error.unwrap_or_else(|| "mureka music task failed".to_string());
                        Ok(Some(failed_outcome(record, &detail)))
                    }
                    GenerationStatus::Canceled => Ok(Some(canceled_outcome(record))),
                    _ => Ok(Some(record_outcome({
                        let mut running = record.clone();
                        running.status = status;
                        running
                    }))),
                }
            }
            _ => Ok(None),
        }
    }
}

/// Vendor surfaces for music generation, split out of the trait impl.
mod surfaces {
    use super::*;

    pub(super) async fn dispatch_suno(
        adapter: &MusicGenerationProviderAdapter,
        record: &GenerationRecord,
        _selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        if inputs.audio_url.is_some()
            || inputs.is_instrumental.is_some()
            || inputs.lyrics_optimizer.is_some()
            || inputs.sample_rate.is_some()
            || inputs.audio_bitrate.is_some()
            || inputs.audio_format.is_some()
        {
            return Err(GenerationsError::InvalidInput(
                "suno music does not support reference audio or MiniMax audio controls; choose minimax or omit those fields"
                    .to_string(),
            ));
        }
        let prompt = if record.operation_type == "lyrics_to_music" {
            compose_lyrics_prompt(inputs)
        } else {
            inputs.prompt.clone()
        };
        let request = SunoMusicGenerationRequest {
            callback_url: None,
            duration: inputs.duration_seconds,
            model: (!inputs.model.is_empty()).then(|| inputs.model.clone()),
            negative_tags: inputs.negative_tags.clone(),
            prompt,
            tags: inputs.tags.clone(),
            title: inputs.title.clone(),
        };
        let response = adapter
            .gateway
            .suno_create_music_generation(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        let Some(task_id) = response
            .task_id
            .as_deref()
            .or(response.id.as_deref())
            .filter(|value| !value.trim().is_empty())
        else {
            return Err(GenerationsError::Provider(
                "suno task response is missing task_id".to_string(),
            ));
        };
        if status_from_vendor(response.status.as_deref()) == GenerationStatus::Failed {
            return Err(GenerationsError::Provider(format!(
                "suno task {task_id} failed"
            )));
        }
        Ok(pending_outcome(
            record,
            task_id,
            vec![task_event(record, task_id)],
        ))
    }

    pub(super) async fn dispatch_minimax(
        adapter: &MusicGenerationProviderAdapter,
        record: &GenerationRecord,
        _selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        if inputs.tags.is_some()
            || inputs.title.is_some()
            || inputs.negative_tags.is_some()
            || inputs.duration_seconds.is_some()
        {
            return Err(GenerationsError::InvalidInput(
                "minimax music does not support tags, title, negativeTags, or durationSeconds; choose suno or omit those fields"
                    .to_string(),
            ));
        }
        let model = if inputs.model.trim().is_empty() {
            "music-3.0".to_string()
        } else {
            inputs.model.clone()
        };
        let request = MiniMaxMusicGenerationRequest {
            audio_url: inputs.audio_url.clone(),
            audio_setting: build_minimax_audio_setting(inputs),
            is_instrumental: inputs.is_instrumental,
            lyrics: minimax_lyrics(record, inputs),
            lyrics_optimizer: inputs.lyrics_optimizer,
            model: model.clone(),
            // URL output keeps the result a playable link instead of a hex
            // payload that would have to be decoded and re-hosted.
            output_format: Some("url".to_string()),
            prompt: (!inputs.prompt.is_empty()).then(|| inputs.prompt.clone()),
            stream: None,
            ..Default::default()
        };
        let response = adapter
            .gateway
            .minimax_create_music_generation(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        if let Some(base) = response.base_resp.as_ref() {
            if let Some(code) = base.status_code {
                if code != 0 {
                    return Err(GenerationsError::Provider(format!(
                        "minimax music generation failed with status {code}: {}",
                        base.status_msg.as_deref().unwrap_or("no message")
                    )));
                }
            }
        }
        // MiniMax data.status: 1 means in progress, 2 means finished. The
        // synchronous surface has no polling handle, so anything unfinished
        // is surfaced as a provider error instead of a stuck pending record.
        let Some(data) = response.data.as_ref() else {
            return Err(GenerationsError::Provider(
                "minimax music generation response is missing data".to_string(),
            ));
        };
        if data.status != Some(2) {
            return Err(GenerationsError::Provider(format!(
                "minimax music generation is unfinished (data.status {:?})",
                data.status
            )));
        }
        let Some(audio) = data
            .audio
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        else {
            return Err(GenerationsError::Provider(
                "minimax music generation returned no audio location".to_string(),
            ));
        };
        let duration_seconds = data
            .extra_info
            .as_ref()
            .and_then(|extra| extra.music_duration);
        let mime = audio_mime_from_format(inputs.audio_format.as_deref());
        let mut usage = GenerationUsage::new("minimax");
        usage.model = Some(model);
        usage.audio_seconds = duration_seconds.unwrap_or_default();
        Ok(succeeded_outcome(
            record,
            vec![music_result_with_mime(
                record,
                audio,
                mime,
                duration_seconds,
            )],
            Some(usage),
            Vec::new(),
        ))
    }

    pub(super) async fn dispatch_elevenlabs(
        adapter: &MusicGenerationProviderAdapter,
        record: &GenerationRecord,
        _selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        if inputs.tags.is_some()
            || inputs.title.is_some()
            || inputs.negative_tags.is_some()
            || inputs.sample_rate.is_some()
            || inputs.audio_bitrate.is_some()
            || inputs.audio_url.is_some()
            || inputs.lyrics_optimizer.is_some()
        {
            return Err(GenerationsError::InvalidInput(
                "elevenlabs music does not support tags, title, negativeTags, sampleRate, audioBitrate, audioUrl, or lyricsOptimizer; omit those fields"
                    .to_string(),
            ));
        }
        let request = ElevenLabsMusicGenerationRequest {
            force_instrumental: inputs.is_instrumental,
            generation_mode: inputs.mode.clone(),
            lyrics_text: inputs.lyrics.clone(),
            model_id: (!inputs.model.trim().is_empty()).then(|| inputs.model.clone()),
            music_length_ms: inputs
                .duration_seconds
                .map(|seconds| (seconds * 1000.0).round() as i64),
            prompt: Some(inputs.prompt.clone()).filter(|value| !value.trim().is_empty()),
            seed: inputs.seed,
            ..Default::default()
        };
        let output_format = inputs
            .audio_format
            .as_deref()
            .or(inputs.response_format.as_deref());
        let bytes = adapter
            .gateway
            .elevenlabs_create_music_generation(&request, output_format)
            .await
            .map_err(crate::media_sdk_error)?;
        if bytes.is_empty() {
            return Err(GenerationsError::Provider(
                "elevenlabs music generation returned no audio bytes".to_string(),
            ));
        }
        let mime = elevenlabs_music_mime(output_format);
        let mut usage = GenerationUsage::new("elevenlabs");
        usage.model = (!inputs.model.trim().is_empty()).then(|| inputs.model.clone());
        usage.audio_seconds = inputs.duration_seconds.unwrap_or_default();
        Ok(succeeded_outcome(
            record,
            vec![music_result_with_mime(
                record,
                &data_uri(&bytes, mime),
                mime,
                inputs.duration_seconds,
            )],
            Some(usage),
            Vec::new(),
        ))
    }

    /// Stability AI Stable Audio music (`POST /v2beta/audio/stable-audio-2/
    /// text-to-audio`). Stable Audio answers audio bytes synchronously; the
    /// SFX tier is chosen with the catalog `-sfx` model suffix, which maps.
    pub(super) async fn dispatch_stability_ai(
        adapter: &MusicGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        if inputs.tags.is_some()
            || inputs.title.is_some()
            || inputs.negative_tags.is_some()
            || inputs.sample_rate.is_some()
            || inputs.audio_bitrate.is_some()
            || inputs.audio_url.is_some()
            || inputs.lyrics.is_some()
            || inputs.lyrics_optimizer.is_some()
            || inputs.is_instrumental.is_some()
        {
            return Err(GenerationsError::InvalidInput(
                "stability_ai music does not support tags, title, negativeTags, sampleRate, audioBitrate, audioUrl, lyrics, lyricsOptimizer, or isInstrumental; omit those fields"
                    .to_string(),
            ));
        }
        let model = stability_music_model(&inputs.model);
        let output_format = inputs
            .audio_format
            .as_deref()
            .or(inputs.response_format.as_deref());
        let request = StabilityAudioRequest {
            prompt: inputs.prompt.clone(),
            model: Some(model.clone()),
            duration: inputs.duration_seconds.filter(|value| *value > 0.0),
            output_format: output_format.map(str::trim).map(str::to_ascii_lowercase),
            seed: inputs.seed,
            cfg_scale: inputs.cfg_scale,
            steps: None,
        };
        let bytes = adapter
            .gateway
            .stability_create_audio(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        if bytes.is_empty() {
            return Err(GenerationsError::Provider(
                "stability_ai music generation returned no audio bytes".to_string(),
            ));
        }
        let mime = stability_audio_mime(output_format);
        let mut usage = GenerationUsage::new("stability_ai");
        usage.model = Some(model);
        usage.audio_seconds = inputs.duration_seconds.unwrap_or_default();
        Ok(succeeded_outcome(
            record,
            vec![music_result_with_mime(
                record,
                &data_uri(&bytes, mime),
                mime,
                inputs.duration_seconds,
            )],
            Some(usage),
            Vec::new(),
        ))
    }

    pub(super) async fn dispatch_mureka(
        adapter: &MusicGenerationProviderAdapter,
        record: &GenerationRecord,
        _selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        if inputs.is_instrumental.is_some()
            || inputs.lyrics_optimizer.is_some()
            || inputs.sample_rate.is_some()
            || inputs.audio_bitrate.is_some()
            || inputs.audio_format.is_some()
            || inputs.negative_tags.is_some()
            || inputs.seed.is_some()
        {
            return Err(GenerationsError::InvalidInput(
                "mureka music does not support instrumental, lyricsOptimizer, sampleRate, audioBitrate, audioFormat, negativeTags, or seed; omit those fields"
                    .to_string(),
            ));
        }
        let model = if inputs.model.trim().is_empty() {
            "mureka-v7.5".to_string()
        } else {
            inputs.model.clone()
        };
        let tags = inputs
            .tags
            .as_deref()
            .map(|tags| {
                tags.split(',')
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .filter(|tags| !tags.is_empty());
        let request = MurekaMusicGenerationRequest {
            callback_url: None,
            duration: inputs
                .duration_seconds
                .map(|seconds| seconds.round() as i64),
            lyrics: inputs.lyrics.clone(),
            model: model.clone(),
            prompt: Some(inputs.prompt.clone()).filter(|value| !value.trim().is_empty()),
            reference_audio_url: inputs.audio_url.clone(),
            tags,
            title: inputs.title.clone(),
        };
        let task = adapter
            .gateway
            .mureka_create_music_generation(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        if status_from_vendor(task.status.as_deref()) == GenerationStatus::Failed {
            return Err(GenerationsError::Provider(
                "mureka music task failed".to_string(),
            ));
        }
        let Some(task_id) = task
            .task_id
            .as_deref()
            .or(task.id.as_deref())
            .filter(|value| !value.trim().is_empty())
        else {
            if let Some(audio_url) = task.audio_url.as_deref() {
                let mut usage = GenerationUsage::new("mureka");
                usage.model = Some(model);
                usage.audio_seconds = task.duration.unwrap_or_default() as f64;
                return Ok(succeeded_outcome(
                    record,
                    vec![music_result(
                        record,
                        audio_url,
                        task.duration.map(|seconds| seconds as f64),
                    )],
                    Some(usage),
                    Vec::new(),
                ));
            }
            return Err(GenerationsError::Provider(
                "mureka music task response is missing task_id".to_string(),
            ));
        };
        Ok(pending_outcome(
            record,
            task_id,
            vec![task_event(record, task_id)],
        ))
    }
}

fn compose_lyrics_prompt(inputs: &GenerationCommandInputs) -> String {
    let mut segments = Vec::new();
    if let Some(lyrics) = inputs
        .lyrics
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        segments.push(lyrics.to_string());
    }
    segments.push(inputs.prompt.clone());
    segments.join("\n\n")
}

/// MiniMax takes lyrics as a dedicated field, so lyrics_to_music maps directly
/// instead of composing a combined prompt like Suno.
fn minimax_lyrics(record: &GenerationRecord, inputs: &GenerationCommandInputs) -> Option<String> {
    if record.operation_type != "lyrics_to_music" {
        return None;
    }
    inputs
        .lyrics
        .clone()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| (!inputs.prompt.is_empty()).then(|| inputs.prompt.clone()))
}

fn build_minimax_audio_setting(
    inputs: &GenerationCommandInputs,
) -> Option<cloudrouter_open_sdk::models::MiniMaxMusicAudioSetting> {
    if inputs.sample_rate.is_none()
        && inputs.audio_bitrate.is_none()
        && inputs.audio_format.is_none()
    {
        return None;
    }
    Some(cloudrouter_open_sdk::models::MiniMaxMusicAudioSetting {
        sample_rate: inputs.sample_rate,
        bitrate: inputs.audio_bitrate,
        format: inputs.audio_format.clone(),
    })
}

/// Map a requested audio container onto the audio content type.
fn stability_music_model(model: &str) -> String {
    let trimmed = model.trim();
    let trimmed = trimmed.strip_suffix("-sfx").unwrap_or(trimmed);
    match trimmed {
        "stable-audio-2" => "stable-audio-2".to_string(),
        "stable-audio-2.5" => "stable-audio-2.5".to_string(),
        _ if trimmed.contains("2.5") => "stable-audio-2.5".to_string(),
        _ => "stable-audio-2".to_string(),
    }
}

fn stability_audio_mime(format: Option<&str>) -> &'static str {
    match format
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("wav") => "audio/wav",
        _ => "audio/mpeg",
    }
}

fn audio_mime_from_format(format: Option<&str>) -> &'static str {
    match format.map(str::trim).map(str::to_ascii_lowercase) {
        Some(format) => match format.as_str() {
            "wav" => "audio/wav",
            "ogg" => "audio/ogg",
            "aac" => "audio/aac",
            "flac" => "audio/flac",
            "pcm" => "audio/pcm",
            // Anything unrecognized defaults to the mp3 container.
            _ => "audio/mpeg",
        },
        None => "audio/mpeg",
    }
}

fn elevenlabs_music_mime(format: Option<&str>) -> &'static str {
    let format = format
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if format.starts_with("wav") {
        "audio/wav"
    } else if format.starts_with("ogg") {
        "audio/ogg"
    } else if format.starts_with("aac") {
        "audio/aac"
    } else if format.starts_with("flac") {
        "audio/flac"
    } else if format.starts_with("pcm") {
        "audio/pcm"
    } else {
        "audio/mpeg"
    }
}

fn data_uri(bytes: &[u8], mime: &str) -> String {
    use base64::Engine as _;
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

fn music_result(
    record: &GenerationRecord,
    url: &str,
    duration_seconds: Option<f64>,
) -> GenerationResult {
    music_result_with_mime(record, url, "audio/mpeg", duration_seconds)
}

fn music_result_with_mime(
    record: &GenerationRecord,
    url: &str,
    mime: &str,
    duration_seconds: Option<f64>,
) -> GenerationResult {
    GenerationResult {
        id: format!("{}:music-{}", record.id, uuid::Uuid::new_v4()),
        generation_id: record.id.clone(),
        result_type: "music".to_string(),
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
            media_type: Some("music".to_string()),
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cloudrouter_open_sdk::models::{
        MiniMaxMusicData, MiniMaxMusicExtraInfo, MiniMaxMusicGenerationResponse,
        SunoMusicGenerationResponse, SunoMusicGenerationTaskResponse, SunoMusicTrack,
    };
    use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
    use sdkwork_intelligence_generations_service::domain::models::{
        CreateGenerationCommandRequest, GenerationModality, GenerationRecord, GenerationStatus,
    };
    use sdkwork_intelligence_generations_service::ports::{
        GenerationDispatchOutcome, GenerationProvider,
    };

    use crate::gateway::test_support::ScriptedGateway;

    use super::*;

    fn sample_record(operation_type: &str) -> GenerationRecord {
        GenerationRecord {
            conversation_id: None,
            id: "gen-1".to_string(),
            tenant_id: "tenant-1".to_string(),
            organization_id: None,
            user_id: "user-1".to_string(),
            modality: GenerationModality::Music,
            operation_type: operation_type.to_string(),
            source_provider: None,
            source_job_id: None,
            prompt_preview: Some("gen".to_string()),
            status: GenerationStatus::Queued,
            favorite: false,
            result_count: 0,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    fn music_command(
        vendor: &str,
        model: &str,
        parameters: serde_json::Value,
    ) -> CreateGenerationCommandRequest {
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
            prompt: "rainy night synth".to_string(),
            model: Some(model.to_string()),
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

    async fn dispatch(
        gateway: Arc<ScriptedGateway>,
        record: &GenerationRecord,
        command: &CreateGenerationCommandRequest,
    ) -> GenerationDispatchOutcome {
        let adapter = MusicGenerationProviderAdapter::new(gateway, "suno");
        adapter
            .dispatch(record, command, &context())
            .await
            .expect("music dispatch must succeed")
    }

    #[tokio::test]
    async fn music_suno_dispatch_pends_on_task_id() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.suno_create_task.lock().unwrap() = Some(SunoMusicGenerationResponse {
            task_id: Some("suno-task-1".to_string()),
            status: Some("pending".to_string()),
            ..Default::default()
        });
        let command = music_command(
            "suno",
            "suno-v5",
            serde_json::json!({
                "tags": "synth,dance",
                "title": "Neon Drive",
                "negativeTags": "metal,noise",
                "generationConfig": { "durationSeconds": 30 }
            }),
        );
        let outcome = dispatch(gateway.clone(), &sample_record("text_to_music"), &command).await;
        assert_eq!(outcome.record.status, GenerationStatus::Running);
        assert_eq!(outcome.record.source_provider.as_deref(), Some("suno"));
        assert_eq!(outcome.record.source_job_id.as_deref(), Some("suno-task-1"));
        let request = gateway
            .last_suno_create_request
            .lock()
            .unwrap()
            .clone()
            .expect("suno request captured");
        assert_eq!(request.model.as_deref(), Some("suno-v5"));
        assert_eq!(request.tags.as_deref(), Some("synth,dance"));
        assert_eq!(request.title.as_deref(), Some("Neon Drive"));
        assert_eq!(request.negative_tags.as_deref(), Some("metal,noise"));
        assert_eq!(request.duration, Some(30.0));
        assert_eq!(request.prompt, "rainy night synth");
    }

    #[tokio::test]
    async fn music_suno_lyrics_to_music_composes_prompt() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.suno_create_task.lock().unwrap() = Some(SunoMusicGenerationResponse {
            task_id: Some("suno-task-2".to_string()),
            status: Some("pending".to_string()),
            ..Default::default()
        });
        let command = music_command(
            "suno",
            "",
            serde_json::json!({"lyrics": "[Verse]\nmoonlight"}),
        );
        let _ = dispatch(gateway.clone(), &sample_record("lyrics_to_music"), &command).await;
        let request = gateway
            .last_suno_create_request
            .lock()
            .unwrap()
            .clone()
            .expect("suno request captured");
        assert!(request.prompt.contains("[Verse]"));
        assert!(request.prompt.contains("rainy night synth"));
    }

    #[tokio::test]
    async fn music_minimax_dispatch_returns_url_result_with_wav_mime() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.minimax_music_generation.lock().unwrap() = Some(MiniMaxMusicGenerationResponse {
            data: Some(MiniMaxMusicData {
                status: Some(2),
                audio: Some("https://cdn.example/song.wav".to_string()),
                extra_info: Some(MiniMaxMusicExtraInfo {
                    music_duration: Some(42.5),
                    ..Default::default()
                }),
            }),
            ..Default::default()
        });
        let command = music_command(
            "minimax",
            "music-3.0",
            serde_json::json!({
                "lyrics": "[Verse]\nmoonlight",
                "audioFormat": "wav",
                "sampleRate": 44100,
                "isInstrumental": false,
                "audioUrl": "https://cdn.example/reference-song.wav"
            }),
        );
        let outcome = dispatch(gateway.clone(), &sample_record("lyrics_to_music"), &command).await;
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(outcome.record.source_provider.as_deref(), Some("minimax"));
        let snapshot = outcome.results[0].resource_snapshot.as_ref().unwrap();
        assert_eq!(
            snapshot.url.as_deref(),
            Some("https://cdn.example/song.wav")
        );
        assert_eq!(snapshot.content_type.as_deref(), Some("audio/wav"));
        assert_eq!(snapshot.duration_ms, Some(42500));
        let usage = outcome.usage.as_ref().unwrap();
        assert_eq!(usage.audio_seconds, 42.5);
        let request = gateway
            .last_minimax_music_request
            .lock()
            .unwrap()
            .clone()
            .expect("minimax request captured");
        assert_eq!(request.model, "music-3.0");
        assert_eq!(request.output_format.as_deref(), Some("url"));
        assert_eq!(
            request.audio_url.as_deref(),
            Some("https://cdn.example/reference-song.wav")
        );
        assert_eq!(request.lyrics.as_deref(), Some("[Verse]\nmoonlight"));
        let setting = request.audio_setting.as_ref().unwrap();
        assert_eq!(setting.sample_rate, Some(44100));
        assert_eq!(setting.format.as_deref(), Some("wav"));
        assert_eq!(request.is_instrumental, Some(false));
    }

    #[tokio::test]
    async fn music_minimax_surfaces_base_resp_failure() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.minimax_music_generation.lock().unwrap() = Some(MiniMaxMusicGenerationResponse {
            base_resp: Some(cloudrouter_open_sdk::models::MiniMaxMusicBaseResp {
                status_code: Some(1004),
                status_msg: Some("invalid api key".to_string()),
            }),
            ..Default::default()
        });
        let adapter = MusicGenerationProviderAdapter::new(gateway, "suno");
        let command = music_command("minimax", "music-3.0", serde_json::json!({}));
        let error = adapter
            .dispatch(&sample_record("text_to_music"), &command, &context())
            .await
            .expect_err("minimax base_resp failure must surface");
        assert!(error.to_string().contains("1004"));
    }

    #[tokio::test]
    async fn music_elevenlabs_dispatch_returns_audio_and_forwards_controls() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.elevenlabs_music_bytes.lock().unwrap() = Some(b"music-bytes".to_vec());
        let command = music_command(
            "elevenlabs",
            "music_v2",
            serde_json::json!({
                "lyrics": "la la",
                "isInstrumental": true,
                "audioFormat": "wav",
                "seed": 77,
                "generationConfig": { "durationSeconds": 12 }
            }),
        );
        let outcome = dispatch(gateway.clone(), &sample_record("lyrics_to_music"), &command).await;
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            outcome.record.source_provider.as_deref(),
            Some("elevenlabs")
        );
        let snapshot = outcome.results[0].resource_snapshot.as_ref().unwrap();
        assert_eq!(snapshot.content_type.as_deref(), Some("audio/wav"));
        assert!(snapshot
            .url
            .as_deref()
            .unwrap()
            .starts_with("data:audio/wav;base64,"));
        let usage = outcome.usage.as_ref().unwrap();
        assert_eq!(usage.model.as_deref(), Some("music_v2"));
        assert_eq!(usage.audio_seconds, 12.0);

        let (request, output_format) = gateway
            .last_elevenlabs_music_request
            .lock()
            .unwrap()
            .clone()
            .expect("elevenlabs music request captured");
        assert_eq!(request.model_id.as_deref(), Some("music_v2"));
        assert_eq!(request.prompt.as_deref(), Some("rainy night synth"));
        assert_eq!(request.lyrics_text.as_deref(), Some("la la"));
        assert_eq!(request.music_length_ms, Some(12_000));
        assert_eq!(request.force_instrumental, Some(true));
        assert_eq!(request.seed, Some(77));
        assert_eq!(output_format.as_deref(), Some("wav"));
    }

    #[tokio::test]
    async fn music_mureka_create_pends_and_retrieve_collects_audio() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.mureka_create_task.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::MurekaMusicGenerationTask {
                task_id: Some("mureka-task-1".to_string()),
                status: Some("pending".to_string()),
                ..Default::default()
            });
        let command = music_command(
            "mureka",
            "mureka-v8",
            serde_json::json!({
                "lyrics": "[Verse] moonlight",
                "tags": "synth, dance",
                "title": "Neon Drive",
                "audioUrl": "https://cdn.example/reference.wav",
                "generationConfig": { "durationSeconds": 30 }
            }),
        );
        let outcome = dispatch(gateway.clone(), &sample_record("lyrics_to_music"), &command).await;
        assert_eq!(outcome.record.status, GenerationStatus::Running);
        assert_eq!(outcome.record.source_provider.as_deref(), Some("mureka"));
        assert_eq!(
            outcome.record.source_job_id.as_deref(),
            Some("mureka-task-1")
        );

        let request = gateway
            .last_mureka_music_request
            .lock()
            .unwrap()
            .clone()
            .expect("mureka request captured");
        assert_eq!(request.model, "mureka-v8");
        assert_eq!(request.prompt.as_deref(), Some("rainy night synth"));
        assert_eq!(request.lyrics.as_deref(), Some("[Verse] moonlight"));
        assert_eq!(
            request.tags,
            Some(vec!["synth".to_string(), "dance".to_string()])
        );
        assert_eq!(request.title.as_deref(), Some("Neon Drive"));
        assert_eq!(
            request.reference_audio_url.as_deref(),
            Some("https://cdn.example/reference.wav")
        );
        assert_eq!(request.duration, Some(30));

        *gateway.mureka_retrieve_task.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::MurekaMusicGenerationTask {
                status: Some("succeeded".to_string()),
                audio_url: Some("https://cdn.example/mureka-song.mp3".to_string()),
                duration: Some(45),
                ..Default::default()
            });
        let adapter = MusicGenerationProviderAdapter::new(gateway, "suno");
        let retrieved = adapter
            .retrieve(&outcome.record, &context())
            .await
            .expect("mureka retrieve succeeds")
            .expect("mureka task was retrieved");
        assert_eq!(retrieved.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            retrieved.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("https://cdn.example/mureka-song.mp3")
        );
        assert_eq!(retrieved.usage.unwrap().audio_seconds, 45.0);
    }

    #[tokio::test]
    async fn music_rejects_controls_that_the_vendor_cannot_forward() {
        for (vendor, parameters, expected) in [
            (
                "suno",
                serde_json::json!({"audioUrl": "https://cdn.example/reference.wav"}),
                "does not support reference audio",
            ),
            (
                "minimax",
                serde_json::json!({"tags": "synth,dance"}),
                "does not support tags",
            ),
        ] {
            let gateway = Arc::new(ScriptedGateway::default());
            let command = music_command(vendor, "music-model", parameters);
            let adapter = MusicGenerationProviderAdapter::new(gateway, "suno");
            let error = adapter
                .dispatch(&sample_record("text_to_music"), &command, &context())
                .await
                .expect_err("vendor-specific controls must not be silently dropped");
            assert!(
                error.to_string().contains(expected),
                "{vendor} must reject the unsupported control: {error}"
            );
        }
    }

    #[tokio::test]
    async fn music_rejects_unknown_vendor() {
        let gateway = Arc::new(ScriptedGateway::default());
        let adapter = MusicGenerationProviderAdapter::new(gateway, "suno");
        let command = music_command("openai", "gpt-music", serde_json::json!({}));
        let error = adapter
            .dispatch(&sample_record("text_to_music"), &command, &context())
            .await
            .expect_err("unknown music vendor must be rejected");
        assert!(error.to_string().contains("not supported"));
    }

    #[tokio::test]
    async fn music_suno_retrieve_collects_tracks() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.suno_retrieve_task.lock().unwrap() = Some(SunoMusicGenerationTaskResponse {
            status: Some("succeeded".to_string()),
            tracks: Some(vec![SunoMusicTrack {
                audio_url: Some("https://cdn.example/track.mp3".to_string()),
                duration: Some(30.0),
                ..Default::default()
            }]),
            ..Default::default()
        });
        let adapter = MusicGenerationProviderAdapter::new(gateway, "suno");
        let mut record = sample_record("text_to_music");
        record.source_provider = Some("suno".to_string());
        record.source_job_id = Some("suno-task-1".to_string());
        let outcome = adapter
            .retrieve(&record, &context())
            .await
            .expect("retrieve must succeed")
            .expect("suno retrieve returns an outcome");
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(outcome.results.len(), 1);
        assert_eq!(
            outcome.results[0]
                .resource_snapshot
                .as_ref()
                .unwrap()
                .url
                .as_deref(),
            Some("https://cdn.example/track.mp3")
        );
    }

    #[tokio::test]
    async fn music_suno_retrieve_keeps_pending_and_surfaces_vendor_failures() {
        let gateway = Arc::new(ScriptedGateway::default());
        let adapter = MusicGenerationProviderAdapter::new(gateway.clone(), "suno");
        let mut record = sample_record("text_to_music");
        record.source_provider = Some("suno".to_string());
        record.source_job_id = Some("suno-task-2".to_string());
        record.status = GenerationStatus::Running;

        *gateway.suno_retrieve_task.lock().unwrap() = Some(SunoMusicGenerationTaskResponse {
            status: Some("running".to_string()),
            task_id: Some("suno-task-2".to_string()),
            ..Default::default()
        });
        let pending = adapter
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("suno retrieve produces an outcome");
        assert_eq!(pending.record.status, GenerationStatus::Running);
        assert_eq!(pending.record.source_job_id.as_deref(), Some("suno-task-2"));

        *gateway.suno_retrieve_task.lock().unwrap() = Some(SunoMusicGenerationTaskResponse {
            status: Some("failed".to_string()),
            task_id: Some("suno-task-2".to_string()),
            error: Some(cloudrouter_open_sdk::models::ProviderTaskError {
                code: Some("quota_exhausted".to_string()),
                message: Some("no credits".to_string()),
                r#type: None,
            }),
            ..Default::default()
        });
        let failed = adapter
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("suno retrieve produces an outcome");
        assert_eq!(failed.record.status, GenerationStatus::Failed);
        assert!(failed
            .timeline_events
            .iter()
            .filter_map(|event| event.message.as_deref())
            .any(|message| {
                message.contains("quota_exhausted") && message.contains("no credits")
            }));

        *gateway.suno_retrieve_task.lock().unwrap() = Some(SunoMusicGenerationTaskResponse {
            status: Some("succeeded".to_string()),
            task_id: Some("suno-task-2".to_string()),
            ..Default::default()
        });
        let empty = adapter
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("suno retrieve produces an outcome");
        assert_eq!(empty.record.status, GenerationStatus::Failed);
        assert!(empty.results.is_empty());
    }

    #[tokio::test]
    async fn music_mureka_retrieve_surfaces_error_fields_and_canceled_state() {
        let gateway = Arc::new(ScriptedGateway::default());
        let adapter = MusicGenerationProviderAdapter::new(gateway.clone(), "suno");
        let mut record = sample_record("text_to_music");
        record.source_provider = Some("mureka".to_string());
        record.source_job_id = Some("mureka-task-1".to_string());
        record.status = GenerationStatus::Running;

        *gateway.mureka_retrieve_task.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::MurekaMusicGenerationTask {
                status: Some("failed".to_string()),
                error: Some(std::collections::HashMap::from([
                    ("code".to_string(), "bad_audio".to_string()),
                    ("message".to_string(), "invalid source".to_string()),
                ])),
                ..Default::default()
            });
        let failed = adapter
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("mureka retrieve produces an outcome");
        assert_eq!(failed.record.status, GenerationStatus::Failed);
        assert!(failed
            .timeline_events
            .iter()
            .filter_map(|event| event.message.as_deref())
            .any(|message| {
                message.contains("bad_audio") && message.contains("invalid source")
            }));

        *gateway.mureka_retrieve_task.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::MurekaMusicGenerationTask {
                status: Some("cancelled".to_string()),
                ..Default::default()
            });
        let canceled = adapter
            .retrieve(&record, &context())
            .await
            .unwrap()
            .expect("mureka retrieve produces an outcome");
        assert_eq!(canceled.record.status, GenerationStatus::Canceled);
    }
}
