//! Voice provider adapters (speech synthesis, transcription, translation).
//!
//! Speech synthesis is vendor-unified like image generation: one adapter
//! dispatching to per-vendor surfaces — OpenAI-compatible audio speech
//! (`gpt-4o-mini-tts`), ElevenLabs text-to-speech (`voice_id` path surface),
//! Volcengine Ark speech (`/api/v3/audio/speech`, OpenAI-shaped body), and
//! MiniMax T2A v2 (`/v1/t2a_v2`, decoded from hex audio). Transcription and
//! translation stay on the OpenAI-compatible surface.

use std::sync::Arc;

use async_trait::async_trait;
use cloudrouter_open_sdk::models::{
    AlibabaSpeechInput, AlibabaSpeechRequest, BytedanceSpeechRequest, BytedanceTtsAudioParams,
    BytedanceTtsRequestParams, ElevenLabsTextToSpeechRequest, ElevenLabsVoiceSettings,
    MinimaxTextToSpeechRequest, OpenAiAudioTranscriptionRequest, OpenAiAudioTranslationRequest,
    OpenAiFileReferenceInput, OpenAiSpeechCreateRequest,
};
use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
use sdkwork_intelligence_generations_service::domain::models::{
    CreateGenerationCommandRequest, GenerationModality, GenerationRecord, GenerationResult,
    MediaResource,
};
use sdkwork_intelligence_generations_service::error::GenerationsError;
use sdkwork_intelligence_generations_service::ports::{
    GenerationDispatchOutcome, GenerationProvider, GenerationUsage,
};
use sdkwork_utils_rust::caller_identity::CallerCredentials;

use crate::gateway::MediaSdkGateway;
use crate::vendor::{resolve_vendor, GenerationCommandInputs, VendorSelection};
use crate::{succeeded_outcome, vendor_failure_message, with_resolved_vendor};

/// Voice generation provider dispatching through the media gateway.
pub struct VoiceGenerationProviderAdapter {
    gateway: Arc<dyn MediaSdkGateway>,
    default_vendor: String,
    default_model: Option<String>,
    default_voice_id: Option<String>,
}

impl VoiceGenerationProviderAdapter {
    /// Create a voice provider bound to a media gateway.
    pub fn new(gateway: Arc<dyn MediaSdkGateway>, default_vendor: impl Into<String>) -> Self {
        Self {
            gateway,
            default_vendor: default_vendor.into(),
            default_model: None,
            default_voice_id: None,
        }
    }

    /// Backend-selected speech defaults, applied only when the caller omits
    /// `model` / `voiceId` / `voice`.
    pub fn with_speech_defaults(
        mut self,
        default_model: Option<String>,
        default_voice_id: Option<String>,
    ) -> Self {
        self.default_model = default_model;
        self.default_voice_id = default_voice_id;
        self
    }

    /// Caller-bound clone: the gateway carries the authenticated caller's dual
    /// tokens for this dispatch (`APP_SDK_INTEGRATION_SPEC.md` §5.2.1).
    fn bind_caller(&self, caller: &CallerCredentials) -> Self {
        Self {
            gateway: self.gateway.with_caller(caller),
            default_vendor: self.default_vendor.clone(),
            default_model: self.default_model.clone(),
            default_voice_id: self.default_voice_id.clone(),
        }
    }
}

#[async_trait]
impl GenerationProvider for VoiceGenerationProviderAdapter {
    fn modality(&self) -> GenerationModality {
        GenerationModality::Voice
    }

    fn operation_types(&self) -> Vec<&str> {
        vec!["speech", "transcription", "translation"]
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
        // Seed TTS (`bytedance`) is its own speech surface even though the
        // image/video alias table maps `bytedance` catalog models onto the
        // Volcengine Ark gateway. Detect the raw speech vendor before that
        // alias applies so a Seed TTS voice reaches `/bytedance/.../tts`.
        let raw_vendor = raw_speech_vendor(command, &self.default_vendor);
        let vendor = if matches!(
            raw_vendor.as_str(),
            "bytedance" | "byte_dance" | "byte-dance"
        ) {
            "bytedance".to_string()
        } else {
            selection.vendor.clone()
        };
        // Persist the resolved vendor so reads/reporting attribute the record
        // to the surface that dispatched it (mirrors the image adapter).
        let record = with_resolved_vendor(record, &vendor);
        match record.operation_type.as_str() {
            "speech" => match vendor.as_str() {
                "openai" => {
                    self::surfaces::dispatch_speech_openai(provider, &record, &inputs).await
                }
                "elevenlabs" => {
                    self::surfaces::dispatch_speech_elevenlabs(
                        provider, &record, &selection, &inputs,
                    )
                    .await
                }
                "volcengine" | "jimeng" => {
                    self::surfaces::dispatch_speech_volcengine(
                        provider, &record, &selection, &inputs,
                    )
                    .await
                }
                "minimax" => {
                    self::surfaces::dispatch_speech_minimax(provider, &record, &inputs).await
                }
                "alibaba" => {
                    self::surfaces::dispatch_speech_alibaba(provider, &record, &inputs).await
                }
                "bytedance" => {
                    self::surfaces::dispatch_speech_bytedance(provider, &record, &inputs).await
                }
                other => Err(GenerationsError::Provider(format!(
                    "voice vendor {other:?} is not supported by the generations provider adapter"
                ))),
            },
            "transcription" => dispatch_transcription(provider, &record, &inputs).await,
            "translation" => dispatch_translation(provider, &record, &inputs).await,
            other => Err(GenerationsError::InvalidInput(format!(
                "voice operation {other:?} is not supported"
            ))),
        }
    }
}

/// Speech vendor before the image/video alias table is applied.
fn raw_speech_vendor(command: &CreateGenerationCommandRequest, default_vendor: &str) -> String {
    command
        .parameters
        .as_ref()
        .and_then(|parameters| parameters.get("vendor"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|vendor| !vendor.is_empty())
        .map(str::to_ascii_lowercase)
        .or_else(|| {
            command
                .model
                .as_deref()
                .and_then(|model| model.split_once('/'))
                .map(|(prefix, model)| (prefix.trim(), model.trim()))
                .filter(|(prefix, model)| !prefix.is_empty() && !model.is_empty())
                .map(|(prefix, _)| prefix.to_ascii_lowercase())
        })
        .unwrap_or_else(|| default_vendor.trim().to_ascii_lowercase())
}

/// Vendor surfaces for speech synthesis, split out of the trait impl.
mod surfaces {
    use super::*;

    pub(super) async fn dispatch_speech_openai(
        adapter: &VoiceGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_unmapped_speech_controls("openai", inputs)?;
        // The shared catalog retired `gpt-4o-mini-tts`; use the active OpenAI
        // audio model when the command omits one.
        let model = model_or_default_with(adapter, inputs, "gpt-audio-1.5");
        let request = OpenAiSpeechCreateRequest {
            input: inputs.prompt.clone(),
            model: model.clone(),
            response_format: inputs.response_format.clone(),
            speed: inputs.speed,
            voice: inputs
                .voice
                .clone()
                .or_else(|| inputs.voice_id.clone())
                .or_else(|| adapter.default_voice_id.clone())
                .unwrap_or_else(|| "alloy".to_string()),
            ..Default::default()
        };
        let bytes = speech_bytes(adapter.gateway.openai_create_speech(&request).await)?;
        let mime = audio_mime_from_format(inputs.response_format.as_deref());
        let mut usage = GenerationUsage::new("openai");
        usage.model = Some(model);
        Ok(succeeded_outcome(
            record,
            vec![audio_result(record, &data_url(&bytes, mime), mime, None)],
            Some(usage),
            Vec::new(),
        ))
    }

    pub(super) async fn dispatch_speech_elevenlabs(
        adapter: &VoiceGenerationProviderAdapter,
        record: &GenerationRecord,
        selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        if inputs.emotion.is_some()
            || inputs.sample_rate.is_some()
            || inputs.audio_bitrate.is_some()
        {
            return Err(GenerationsError::InvalidInput(
                "elevenlabs speech does not support emotion, sampleRate, or audioBitrate; omit those controls or choose minimax"
                    .to_string(),
            ));
        }
        let voice_id = inputs
            .voice_id
            .clone()
            .or_else(|| inputs.voice.clone())
            .or_else(|| adapter.default_voice_id.clone())
            .ok_or_else(|| {
                GenerationsError::InvalidInput(
                    "elevenlabs speech requires a voiceId (ElevenLabs voice id)".to_string(),
                )
            })?;
        let model = model_or_default_with(adapter, inputs, "eleven_multilingual_v2");
        let request = ElevenLabsTextToSpeechRequest {
            language_code: inputs.language.clone(),
            model_id: Some(model.clone()),
            seed: inputs.seed,
            text: inputs.prompt.clone(),
            voice_settings: voice_settings(inputs),
            ..Default::default()
        };
        let output_format = inputs
            .audio_format
            .as_deref()
            .or(inputs.response_format.as_deref());
        let response = adapter
            .gateway
            .elevenlabs_create_text_to_speech(&voice_id, &request, output_format)
            .await
            .map_err(|error| GenerationsError::Provider(error.to_string()))?;
        let url = response
            .audio_url
            .clone()
            .or_else(|| response.url.clone())
            .ok_or_else(|| {
                GenerationsError::Provider(format!(
                    "elevenlabs speech response is missing the audio url (status {:?}, id {:?})",
                    response.status, response.id
                ))
            })?;
        let mime = audio_mime_from_format(output_format);
        let mut usage = GenerationUsage::new("elevenlabs");
        usage.model = Some(model);
        let _ = selection;
        Ok(succeeded_outcome(
            record,
            vec![audio_result(record, &url, mime, None)],
            Some(usage),
            Vec::new(),
        ))
    }

    pub(super) async fn dispatch_speech_volcengine(
        adapter: &VoiceGenerationProviderAdapter,
        record: &GenerationRecord,
        selection: &VendorSelection,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        reject_unmapped_speech_controls("volcengine", inputs)?;
        let model = model_or_default_with(adapter, inputs, "doubao-tts");
        let request = OpenAiSpeechCreateRequest {
            input: inputs.prompt.clone(),
            model: model.clone(),
            // Ark speech accepts the OpenAI response_format/speed fields; the
            // speed ratio mirrors the shared speech speed parameter.
            response_format: inputs.response_format.clone(),
            speed: inputs.speed,
            voice: inputs
                .voice
                .clone()
                .or_else(|| inputs.voice_id.clone())
                .or_else(|| adapter.default_voice_id.clone())
                .unwrap_or_else(|| "zh_female_cancan_mars".to_string()),
            ..Default::default()
        };
        let bytes = speech_bytes(adapter.gateway.volcengine_create_speech(&request).await)?;
        let mime = audio_mime_from_format(inputs.response_format.as_deref());
        let mut usage = GenerationUsage::new("volcengine");
        usage.model = Some(model);
        let _ = selection;
        Ok(succeeded_outcome(
            record,
            vec![audio_result(record, &data_url(&bytes, mime), mime, None)],
            Some(usage),
            Vec::new(),
        ))
    }

    /// Alibaba DashScope Qwen-Audio-TTS / CosyVoice: a synchronous REST call
    /// that answers an audio URL.
    pub(super) async fn dispatch_speech_alibaba(
        adapter: &VoiceGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        if inputs.seed.is_some()
            || inputs.stability.is_some()
            || inputs.similarity.is_some()
            || inputs.style.is_some()
            || inputs.emotion.is_some()
            || inputs.audio_format.is_some()
            || inputs.sample_rate.is_some()
            || inputs.audio_bitrate.is_some()
            || inputs.speed.is_some()
        {
            return Err(GenerationsError::InvalidInput(
                "alibaba speech does not support speed, seed, stability, similarity, style, emotion, audioFormat, sampleRate, or audioBitrate; omit those controls"
                    .to_string(),
            ));
        }
        let Some(voice) = inputs
            .voice_id
            .clone()
            .or_else(|| inputs.voice.clone())
            .or_else(|| adapter.default_voice_id.clone())
        else {
            return Err(GenerationsError::InvalidInput(
                "alibaba speech requires a voiceId or voice".to_string(),
            ));
        };
        let model = model_or_default_with(adapter, inputs, "qwen3-tts-flash");
        let request = AlibabaSpeechRequest {
            model: model.clone(),
            input: AlibabaSpeechInput {
                text: inputs.prompt.clone(),
                voice,
                instructions: None,
                language_type: inputs.language.clone(),
                optimize_instructions: None,
            },
            parameters: None,
        };
        let response = adapter
            .gateway
            .alibaba_create_speech(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        if let Some(code) = response
            .code
            .as_deref()
            .map(str::trim)
            .filter(|code| !code.is_empty())
        {
            return Err(GenerationsError::Provider(vendor_failure_message(
                "alibaba speech synthesis failed",
                Some(code),
            )));
        }
        let url = alibaba_speech_url(response.output.as_ref());
        let Some(url) = url else {
            let finish_reason = response
                .output
                .as_ref()
                .and_then(|output| output.get("finish_reason"))
                .and_then(serde_json::Value::as_str);
            return Err(GenerationsError::Provider(vendor_failure_message(
                "alibaba speech synthesis returned no audio",
                finish_reason,
            )));
        };
        let mime = audio_mime_from_format(
            inputs
                .response_format
                .as_deref()
                .or(inputs.audio_format.as_deref()),
        );
        let mut usage = GenerationUsage::new("alibaba");
        usage.model = Some(model);
        Ok(succeeded_outcome(
            record,
            vec![audio_result(record, &url, mime, None)],
            Some(usage),
            Vec::new(),
        ))
    }

    /// ByteDance Seed TTS 2.0: the vendor streams NDJSON base64 audio frames;
    /// the gateway joins them into one complete audio buffer.
    pub(super) async fn dispatch_speech_bytedance(
        adapter: &VoiceGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        if inputs.seed.is_some()
            || inputs.stability.is_some()
            || inputs.similarity.is_some()
            || inputs.style.is_some()
            || inputs.emotion.is_some()
            || inputs.audio_bitrate.is_some()
            || inputs.speed.is_some()
        {
            return Err(GenerationsError::InvalidInput(
                "bytedance speech does not support speed, seed, stability, similarity, style, emotion, or audioBitrate; omit those controls"
                    .to_string(),
            ));
        }
        let Some(speaker) = inputs
            .voice_id
            .clone()
            .or_else(|| inputs.voice.clone())
            .or_else(|| adapter.default_voice_id.clone())
        else {
            return Err(GenerationsError::InvalidInput(
                "bytedance speech requires a voiceId or voice".to_string(),
            ));
        };
        let model = model_or_default_with(adapter, inputs, "seed-tts-2.0");
        let format = inputs
            .response_format
            .clone()
            .or_else(|| inputs.audio_format.clone())
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "mp3".to_string());
        let request = BytedanceSpeechRequest {
            req_params: BytedanceTtsRequestParams {
                text: inputs.prompt.clone(),
                speaker,
                model: Some(model.clone()),
                audio_params: BytedanceTtsAudioParams {
                    format: format.clone(),
                    sample_rate: inputs.sample_rate.unwrap_or(24_000),
                    loudness_rate: None,
                    speech_rate: None,
                },
                additions: None,
                pronunciation_dict: None,
                ssml: None,
                tone: None,
            },
        };
        let bytes = adapter
            .gateway
            .bytedance_create_speech(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        if bytes.is_empty() {
            return Err(GenerationsError::Provider(
                "bytedance speech synthesis returned no audio bytes".to_string(),
            ));
        }
        let mime = audio_mime_from_format(Some(format.as_str()));
        let mut usage = GenerationUsage::new("bytedance");
        usage.model = Some(model);
        Ok(succeeded_outcome(
            record,
            vec![audio_result(record, &data_url(&bytes, mime), mime, None)],
            Some(usage),
            Vec::new(),
        ))
    }

    pub(super) async fn dispatch_speech_minimax(
        adapter: &VoiceGenerationProviderAdapter,
        record: &GenerationRecord,
        inputs: &GenerationCommandInputs,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        if inputs.stability.is_some()
            || inputs.similarity.is_some()
            || inputs.style.is_some()
            || inputs.seed.is_some()
        {
            return Err(GenerationsError::InvalidInput(
                "minimax speech does not support stability, similarity, style, or seed; omit those controls or choose elevenlabs"
                    .to_string(),
            ));
        }
        let Some(voice_id) = inputs
            .voice_id
            .clone()
            .or_else(|| inputs.voice.clone())
            .or_else(|| adapter.default_voice_id.clone())
        else {
            return Err(GenerationsError::InvalidInput(
                "minimax speech requires a voiceId or voice".to_string(),
            ));
        };
        let model = model_or_default_with(adapter, inputs, "speech-2.6-hd");
        let mut audio_setting = std::collections::HashMap::new();
        if let Some(format) = inputs
            .audio_format
            .as_deref()
            .or(inputs.response_format.as_deref())
        {
            audio_setting.insert("format".to_string(), format.to_string());
        }
        if let Some(sample_rate) = inputs.sample_rate {
            audio_setting.insert("sample_rate".to_string(), sample_rate.to_string());
        }
        if let Some(bitrate) = inputs.audio_bitrate {
            audio_setting.insert("bitrate".to_string(), bitrate.to_string());
        }
        let mut voice_setting = std::collections::HashMap::new();
        voice_setting.insert("voice_id".to_string(), voice_id);
        if let Some(speed) = inputs.speed {
            voice_setting.insert("speed".to_string(), speed.to_string());
        }
        if let Some(emotion) = inputs.emotion.clone() {
            voice_setting.insert("emotion".to_string(), emotion);
        }
        let request = MinimaxTextToSpeechRequest {
            audio_setting: (!audio_setting.is_empty()).then_some(audio_setting),
            language_boost: inputs.language.clone(),
            model: model.clone(),
            output_format: Some("hex".to_string()),
            stream: Some(false),
            text: inputs.prompt.clone(),
            voice_setting: Some(voice_setting),
            ..Default::default()
        };
        let response = adapter
            .gateway
            .minimax_create_text_to_speech(&request)
            .await
            .map_err(crate::media_sdk_error)?;
        if let Some(base) = response.base_resp.as_ref() {
            if let Some(code) = base.status_code {
                if code != 0 {
                    return Err(GenerationsError::Provider(format!(
                        "minimax speech synthesis failed with status {code}: {}",
                        base.status_msg.as_deref().unwrap_or("no message")
                    )));
                }
            }
        }
        let Some(audio) = response
            .data
            .as_ref()
            .and_then(|data| data.get("audio"))
            .map(String::as_str)
            .map(str::trim)
            .filter(|audio| !audio.is_empty())
        else {
            return Err(GenerationsError::Provider(
                "minimax speech synthesis returned no audio".to_string(),
            ));
        };
        let mime = audio_mime_from_format(
            inputs
                .audio_format
                .as_deref()
                .or(inputs.response_format.as_deref()),
        );
        let locator = if audio.starts_with("http://") || audio.starts_with("https://") {
            audio.to_string()
        } else {
            data_url(&decode_hex_audio(audio)?, mime)
        };
        let audio_seconds = response
            .extra_info
            .as_ref()
            .and_then(|extra| extra.get("audio_length"))
            .and_then(|value| value.trim().parse::<f64>().ok())
            .map(|milliseconds| milliseconds / 1000.0)
            .unwrap_or_default();
        let mut usage = GenerationUsage::new("minimax");
        usage.model = Some(model);
        usage.audio_seconds = audio_seconds;
        Ok(succeeded_outcome(
            record,
            vec![audio_result(record, &locator, mime, Some(audio_seconds))],
            Some(usage),
            Vec::new(),
        ))
    }
}

async fn dispatch_transcription(
    adapter: &VoiceGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let reference = audio_reference(inputs);
    let request = OpenAiAudioTranscriptionRequest {
        file: OpenAiFileReferenceInput {
            additional_properties: [("file".to_string(), serde_json::json!(reference))]
                .into_iter()
                .collect(),
        },
        language: inputs.language.clone(),
        model: model_or_default(inputs, "gpt-transcribe"),
        prompt: Some(inputs.prompt.clone()).filter(|value| !value.is_empty()),
        response_format: inputs.response_format.clone(),
    };
    let transcription = adapter
        .gateway
        .openai_create_transcription(&request)
        .await
        .map_err(|error| GenerationsError::Provider(error.to_string()))?;
    let result = GenerationResult {
        id: format!("{}:transcription-{}", record.id, uuid::Uuid::new_v4()),
        generation_id: record.id.clone(),
        result_type: "text".to_string(),
        drive_space_id: None,
        drive_node_id: None,
        drive_uri: None,
        resource_snapshot: None,
        asset_id: None,
        preview_text: Some(transcription.text.clone()),
        created_at: crate::now_iso(),
    };
    let mut usage = GenerationUsage::new("openai");
    usage.audio_seconds = transcription.duration.unwrap_or_default();
    usage.model = Some(model_or_default(inputs, "gpt-transcribe"));
    Ok(succeeded_outcome(
        record,
        vec![result],
        Some(usage),
        Vec::new(),
    ))
}

async fn dispatch_translation(
    adapter: &VoiceGenerationProviderAdapter,
    record: &GenerationRecord,
    inputs: &GenerationCommandInputs,
) -> Result<GenerationDispatchOutcome, GenerationsError> {
    let reference = audio_reference(inputs);
    let request = OpenAiAudioTranslationRequest {
        file: OpenAiFileReferenceInput {
            additional_properties: [("file".to_string(), serde_json::json!(reference))]
                .into_iter()
                .collect(),
        },
        model: model_or_default(inputs, "gpt-transcribe"),
        prompt: Some(inputs.prompt.clone()).filter(|value| !value.is_empty()),
        response_format: inputs.response_format.clone(),
    };
    let translation = adapter
        .gateway
        .openai_create_translation(&request)
        .await
        .map_err(|error| GenerationsError::Provider(error.to_string()))?;
    let result = GenerationResult {
        id: format!("{}:translation-{}", record.id, uuid::Uuid::new_v4()),
        generation_id: record.id.clone(),
        result_type: "text".to_string(),
        drive_space_id: None,
        drive_node_id: None,
        drive_uri: None,
        resource_snapshot: None,
        asset_id: None,
        preview_text: Some(translation.text.clone()),
        created_at: crate::now_iso(),
    };
    let mut usage = GenerationUsage::new("openai");
    usage.audio_seconds = translation.duration.unwrap_or_default();
    usage.model = Some(model_or_default(inputs, "gpt-transcribe"));
    Ok(succeeded_outcome(
        record,
        vec![result],
        Some(usage),
        Vec::new(),
    ))
}

/// Build ElevenLabs `voice_settings` from the shared speech parameters.
fn voice_settings(inputs: &GenerationCommandInputs) -> Option<ElevenLabsVoiceSettings> {
    let settings = ElevenLabsVoiceSettings {
        stability: inputs.stability,
        similarity_boost: inputs.similarity,
        style: inputs.style,
        speed: inputs.speed,
        ..Default::default()
    };
    (inputs.stability.is_some()
        || inputs.similarity.is_some()
        || inputs.style.is_some()
        || inputs.speed.is_some())
    .then_some(settings)
}

fn reject_unmapped_speech_controls(
    vendor: &str,
    inputs: &GenerationCommandInputs,
) -> Result<(), GenerationsError> {
    if inputs.language.is_some()
        || inputs.seed.is_some()
        || inputs.stability.is_some()
        || inputs.similarity.is_some()
        || inputs.style.is_some()
        || inputs.emotion.is_some()
        || inputs.audio_format.is_some()
        || inputs.sample_rate.is_some()
        || inputs.audio_bitrate.is_some()
    {
        return Err(GenerationsError::InvalidInput(format!(
            "{vendor} speech does not support language, seed, stability, similarity, style, emotion, audioFormat, sampleRate, or audioBitrate; choose elevenlabs/minimax or omit those controls"
        )));
    }
    Ok(())
}

fn speech_bytes(
    result: Result<Vec<u8>, cloudrouter_open_sdk::SdkworkError>,
) -> Result<Vec<u8>, GenerationsError> {
    let bytes = result.map_err(|error| GenerationsError::Provider(error.to_string()))?;
    if bytes.is_empty() {
        return Err(GenerationsError::Provider(
            "speech synthesis returned no audio bytes".to_string(),
        ));
    }
    Ok(bytes)
}

fn data_url(bytes: &[u8], mime: &str) -> String {
    use base64::Engine as _;
    format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

fn decode_hex_audio(value: &str) -> Result<Vec<u8>, GenerationsError> {
    let value = value.trim();
    if value.len() % 2 != 0 {
        return Err(GenerationsError::Provider(
            "minimax speech returned odd-length hex audio".to_string(),
        ));
    }
    let digits = value.as_bytes();
    let mut bytes = Vec::with_capacity(digits.len() / 2);
    for pair in digits.chunks_exact(2) {
        let high = (pair[0] as char).to_digit(16).ok_or_else(|| {
            GenerationsError::Provider("minimax speech returned invalid hex audio".to_string())
        })?;
        let low = (pair[1] as char).to_digit(16).ok_or_else(|| {
            GenerationsError::Provider("minimax speech returned invalid hex audio".to_string())
        })?;
        bytes.push(((high << 4) | low) as u8);
    }
    Ok(bytes)
}

/// Extract the synthesized audio URL from an Alibaba DashScope `output`
/// object (`{ "audio": { "url": ... }, "finish_reason": ... }`).
fn alibaba_speech_url(output: Option<&serde_json::Value>) -> Option<String> {
    let output = output?;
    let audio = output.get("audio");
    let url = audio
        .and_then(|audio| audio.get("url"))
        .and_then(serde_json::Value::as_str)
        .or_else(|| output.get("audio_url").and_then(serde_json::Value::as_str))
        .or_else(|| output.get("url").and_then(serde_json::Value::as_str))
        .or_else(|| audio.and_then(serde_json::Value::as_str))?;
    let url = url.trim();
    (!url.is_empty()).then(|| url.to_string())
}

/// Map a requested response format onto the audio content type.
fn audio_mime_from_format(response_format: Option<&str>) -> &'static str {
    match response_format.map(str::trim).map(str::to_ascii_lowercase) {
        Some(format) => match format.as_str() {
            "wav" => "audio/wav",
            "opus" | "ogg" => "audio/ogg",
            "aac" => "audio/aac",
            "flac" => "audio/flac",
            "pcm" => "audio/pcm",
            // ElevenLabs formats like `mp3_44100_128` still carry the mp3
            // container; everything unrecognized defaults to mp3.
            _ => "audio/mpeg",
        },
        None => "audio/mpeg",
    }
}

fn audio_reference(inputs: &GenerationCommandInputs) -> String {
    // Transcription/translation accept audio only. A still image or an
    // arbitrary non-audio asset is not a fallback for missing source audio.
    inputs.audio_url.clone().unwrap_or_default()
}

fn audio_result(
    record: &GenerationRecord,
    url: &str,
    media_type: &str,
    duration_seconds: Option<f64>,
) -> GenerationResult {
    GenerationResult {
        id: format!("{}:audio-{}", record.id, uuid::Uuid::new_v4()),
        generation_id: record.id.clone(),
        result_type: "audio".to_string(),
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
            media_type: Some(media_type.to_string()),
            content_type: Some(media_type.to_string()),
            width: None,
            height: None,
            duration_ms: duration_seconds.map(|seconds| (seconds * 1000.0) as i64),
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

fn model_or_default_with(
    adapter: &VoiceGenerationProviderAdapter,
    inputs: &GenerationCommandInputs,
    fallback: &str,
) -> String {
    if inputs.model.trim().is_empty() {
        adapter
            .default_model
            .clone()
            .unwrap_or_else(|| fallback.to_string())
    } else {
        inputs.model.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cloudrouter_open_sdk::models::ElevenLabsTextToSpeechResponse;
    use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
    use sdkwork_intelligence_generations_service::domain::models::{
        CreateGenerationCommandRequest, GenerationModality, GenerationRecord, GenerationStatus,
    };
    use sdkwork_intelligence_generations_service::ports::{
        GenerationDispatchOutcome, GenerationProvider,
    };

    use crate::gateway::test_support::ScriptedGateway;
    use crate::vendor::VENDOR_ELEVENLABS;

    use super::*;

    fn sample_record() -> GenerationRecord {
        GenerationRecord {
            conversation_id: None,
            id: "gen-1".to_string(),
            tenant_id: "tenant-1".to_string(),
            organization_id: None,
            user_id: "user-1".to_string(),
            modality: GenerationModality::Voice,
            operation_type: "speech".to_string(),
            source_provider: None,
            source_job_id: None,
            prompt_preview: Some("hello world".to_string()),
            status: GenerationStatus::Queued,
            favorite: false,
            result_count: 0,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    fn speech_command(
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
            prompt: "hello world".to_string(),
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
        command: &CreateGenerationCommandRequest,
    ) -> GenerationDispatchOutcome {
        let adapter = VoiceGenerationProviderAdapter::new(gateway, "openai");
        adapter
            .dispatch(&sample_record(), command, &context())
            .await
            .expect("speech dispatch must succeed")
    }

    #[tokio::test]
    async fn speech_openai_uses_openai_surface_with_model_and_voice() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.openai_speech.lock().unwrap() = Some(vec![9u8, 8, 7]);
        let command = speech_command(
            "openai",
            "gpt-4o-mini-tts",
            serde_json::json!({ "voice": "alloy", "responseFormat": "mp3" }),
        );
        let outcome = dispatch(gateway.clone(), &command).await;
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(outcome.record.source_provider.as_deref(), Some("openai"));
        let snapshot = outcome.results[0].resource_snapshot.as_ref().unwrap();
        assert_eq!(snapshot.content_type.as_deref(), Some("audio/mpeg"));
        assert!(snapshot
            .url
            .as_deref()
            .unwrap()
            .starts_with("data:audio/mpeg;base64,"));
        let request = gateway
            .last_openai_speech_request
            .lock()
            .unwrap()
            .clone()
            .expect("openai speech request captured");
        assert_eq!(request.model, "gpt-4o-mini-tts");
        assert_eq!(request.input, "hello world");
        assert_eq!(request.voice, "alloy");
    }

    #[tokio::test]
    async fn speech_elevenlabs_uses_voice_id_surface() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.elevenlabs_text_to_speech.lock().unwrap() = Some(ElevenLabsTextToSpeechResponse {
            audio_url: Some("https://cdn.example/speech.mp3".to_string()),
            id: Some("tts-1".to_string()),
            status: Some("succeeded".to_string()),
            url: None,
        });
        let command = speech_command(
            VENDOR_ELEVENLABS,
            "eleven_multilingual_v2",
            serde_json::json!({
                "voiceId": "21m00Tcm4TlvDq8ikWAM",
                "stability": 0.4,
                "similarity": 0.8,
                "languageCode": "en",
                "seed": 42,
            }),
        );
        let outcome = dispatch(gateway.clone(), &command).await;
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            outcome.record.source_provider.as_deref(),
            Some(VENDOR_ELEVENLABS)
        );
        assert_eq!(outcome.results.len(), 1);
        let snapshot = outcome.results[0].resource_snapshot.as_ref().unwrap();
        assert_eq!(
            snapshot.url.as_deref(),
            Some("https://cdn.example/speech.mp3")
        );
        assert_eq!(snapshot.content_type.as_deref(), Some("audio/mpeg"));
        let (voice_id, request, _format) = gateway
            .last_elevenlabs_text_to_speech
            .lock()
            .unwrap()
            .clone()
            .expect("elevenlabs speech request captured");
        assert_eq!(voice_id, "21m00Tcm4TlvDq8ikWAM");
        assert_eq!(request.model_id.as_deref(), Some("eleven_multilingual_v2"));
        assert_eq!(request.text, "hello world");
        assert_eq!(request.language_code.as_deref(), Some("en"));
        assert_eq!(request.seed, Some(42));
        let settings = request.voice_settings.expect("voice settings mapped");
        assert_eq!(settings.stability, Some(0.4));
        assert_eq!(settings.similarity_boost, Some(0.8));
    }

    #[tokio::test]
    async fn speech_uses_backend_default_model_and_cloned_voice_when_omitted() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.elevenlabs_text_to_speech.lock().unwrap() = Some(ElevenLabsTextToSpeechResponse {
            audio_url: Some("https://cdn.example/speech.mp3".to_string()),
            id: Some("tts-1".to_string()),
            status: Some("succeeded".to_string()),
            url: None,
        });
        let command = speech_command(VENDOR_ELEVENLABS, "", serde_json::json!({}));
        let adapter = VoiceGenerationProviderAdapter::new(gateway.clone(), "openai")
            .with_speech_defaults(
                Some("eleven_multilingual_v2".to_string()),
                Some("cloned-voice-123".to_string()),
            );
        let outcome = adapter
            .dispatch(&sample_record(), &command, &context())
            .await
            .expect("default model and cloned voice must dispatch");
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        let (voice_id, request, _format) = gateway
            .last_elevenlabs_text_to_speech
            .lock()
            .unwrap()
            .clone()
            .expect("elevenlabs speech request captured");
        assert_eq!(voice_id, "cloned-voice-123");
        assert_eq!(request.model_id.as_deref(), Some("eleven_multilingual_v2"));
    }

    #[tokio::test]
    async fn speech_elevenlabs_similarity_only_still_builds_voice_settings() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.elevenlabs_text_to_speech.lock().unwrap() = Some(ElevenLabsTextToSpeechResponse {
            audio_url: Some("https://cdn.example/speech.mp3".to_string()),
            ..Default::default()
        });
        let command = speech_command(
            VENDOR_ELEVENLABS,
            "eleven_multilingual_v2",
            serde_json::json!({
                "voiceId": "21m00Tcm4TlvDq8ikWAM",
                "similarity": 0.9
            }),
        );
        let _ = dispatch(gateway.clone(), &command).await;
        let (_voice_id, request, _format) = gateway
            .last_elevenlabs_text_to_speech
            .lock()
            .unwrap()
            .clone()
            .expect("elevenlabs speech request captured");
        let settings = request
            .voice_settings
            .expect("voice settings built from similarity alone");
        assert_eq!(settings.similarity_boost, Some(0.9));
        assert!(settings.stability.is_none());
    }

    #[tokio::test]
    async fn speech_elevenlabs_requires_a_voice_id() {
        let gateway = Arc::new(ScriptedGateway::default());
        let adapter = VoiceGenerationProviderAdapter::new(gateway, "openai");
        let command = speech_command(
            VENDOR_ELEVENLABS,
            "eleven_multilingual_v2",
            serde_json::json!({}),
        );
        let error = adapter
            .dispatch(&sample_record(), &command, &context())
            .await
            .expect_err("missing voice id must be rejected");
        assert!(error.to_string().contains("voiceId"));
    }

    #[tokio::test]
    async fn speech_rejects_voice_controls_that_the_vendor_cannot_forward() {
        for vendor in ["openai", "volcengine"] {
            let gateway = Arc::new(ScriptedGateway::default());
            let command = speech_command(
                vendor,
                "tts-model",
                serde_json::json!({
                    "voice": "alloy",
                    "stability": 0.4,
                    "seed": 42
                }),
            );
            let adapter = VoiceGenerationProviderAdapter::new(gateway, "openai");
            let error = adapter
                .dispatch(&sample_record(), &command, &context())
                .await
                .expect_err("ElevenLabs-only voice controls must be rejected");
            assert!(
                error.to_string().contains("does not support"),
                "{vendor} must fail closed instead of dropping voice controls: {error}"
            );
        }
    }

    #[tokio::test]
    async fn speech_volcengine_uses_ark_surface_and_wav_mime() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.volcengine_speech.lock().unwrap() = Some(vec![1u8, 2, 3, 4]);
        let command = speech_command(
            "volcengine",
            "doubao-tts",
            serde_json::json!({
                "voice": "zh_female_cancan_mars",
                "responseFormat": "wav",
            }),
        );
        let outcome = dispatch(gateway.clone(), &command).await;
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            outcome.record.source_provider.as_deref(),
            Some("volcengine")
        );
        let snapshot = outcome.results[0].resource_snapshot.as_ref().unwrap();
        assert_eq!(snapshot.content_type.as_deref(), Some("audio/wav"));
        assert!(snapshot
            .url
            .as_deref()
            .unwrap()
            .starts_with("data:audio/wav;base64,"));
        let request = gateway
            .last_volcengine_speech_request
            .lock()
            .unwrap()
            .clone()
            .expect("volcengine speech request captured");
        assert_eq!(request.model, "doubao-tts");
        assert_eq!(request.input, "hello world");
        assert_eq!(request.voice, "zh_female_cancan_mars");
        assert_eq!(request.response_format.as_deref(), Some("wav"));
    }

    #[tokio::test]
    async fn speech_minimax_maps_voice_settings_and_decodes_hex_audio() {
        let gateway = Arc::new(ScriptedGateway::default());
        let data = std::collections::HashMap::from([("audio".to_string(), "010203".to_string())]);
        let extra_info =
            std::collections::HashMap::from([("audio_length".to_string(), "7500".to_string())]);
        *gateway.minimax_speech.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::MinimaxTextToSpeechResponse {
                base_resp: Some(cloudrouter_open_sdk::models::MinimaxBaseResp {
                    status_code: Some(0),
                    status_msg: Some("success".to_string()),
                }),
                data: Some(data),
                extra_info: Some(extra_info),
                ..Default::default()
            });
        let command = speech_command(
            "minimax",
            "speech-2.6-hd",
            serde_json::json!({
                "voiceId": "male-qn-qingse",
                "audioFormat": "wav",
                "sampleRate": 24000,
                "audioBitrate": 128000,
                "speed": 1.1,
                "language": "en",
                "emotion": "happy"
            }),
        );
        let outcome = dispatch(gateway.clone(), &command).await;
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(outcome.record.source_provider.as_deref(), Some("minimax"));
        let snapshot = outcome.results[0].resource_snapshot.as_ref().unwrap();
        assert_eq!(snapshot.content_type.as_deref(), Some("audio/wav"));
        assert_eq!(snapshot.url.as_deref(), Some("data:audio/wav;base64,AQID"));
        let usage = outcome.usage.as_ref().unwrap();
        assert_eq!(usage.model.as_deref(), Some("speech-2.6-hd"));
        assert_eq!(usage.audio_seconds, 7.5);

        let request = gateway
            .last_minimax_speech_request
            .lock()
            .unwrap()
            .clone()
            .expect("minimax speech request captured");
        assert_eq!(request.model, "speech-2.6-hd");
        assert_eq!(request.text, "hello world");
        assert_eq!(request.output_format.as_deref(), Some("hex"));
        assert_eq!(request.stream, Some(false));
        assert_eq!(request.language_boost.as_deref(), Some("en"));
        let audio_setting = request.audio_setting.as_ref().expect("audio settings");
        assert_eq!(audio_setting.get("format").map(String::as_str), Some("wav"));
        assert_eq!(
            audio_setting.get("sample_rate").map(String::as_str),
            Some("24000")
        );
        assert_eq!(
            audio_setting.get("bitrate").map(String::as_str),
            Some("128000")
        );
        let voice_setting = request.voice_setting.as_ref().expect("voice settings");
        assert_eq!(
            voice_setting.get("voice_id").map(String::as_str),
            Some("male-qn-qingse")
        );
        assert_eq!(voice_setting.get("speed").map(String::as_str), Some("1.1"));
        assert_eq!(
            voice_setting.get("emotion").map(String::as_str),
            Some("happy")
        );
    }

    #[tokio::test]
    async fn audio_transcription_forwards_audio_context_and_language() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.openai_transcription.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::OpenAiAudioTranscription {
                text: "hello transcript".to_string(),
                duration: Some(12.5),
                language: Some("en".to_string()),
                ..Default::default()
            });
        let provider = VoiceGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut record = sample_record();
        record.operation_type = "transcription".to_string();
        let command = speech_command(
            "openai",
            "whisper-1",
            serde_json::json!({
                "audioUrl": "https://cdn.example/clip.mp3",
                "language": "en",
                "responseFormat": "json"
            }),
        );
        let outcome = provider
            .dispatch(&record, &command, &context())
            .await
            .expect("transcription dispatch succeeds");
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            outcome.results[0].preview_text.as_deref(),
            Some("hello transcript")
        );
        let usage = outcome.usage.as_ref().unwrap();
        assert_eq!(usage.audio_seconds, 12.5);
        assert_eq!(usage.model.as_deref(), Some("whisper-1"));

        let request = gateway
            .last_openai_transcription_request
            .lock()
            .unwrap()
            .clone()
            .expect("transcription request captured");
        assert_eq!(
            request
                .file
                .additional_properties
                .get("file")
                .and_then(serde_json::Value::as_str),
            Some("https://cdn.example/clip.mp3")
        );
        assert_eq!(request.language.as_deref(), Some("en"));
        assert_eq!(request.prompt.as_deref(), Some("hello world"));
        assert_eq!(request.response_format.as_deref(), Some("json"));
    }

    #[tokio::test]
    async fn audio_translation_forwards_audio_context_and_parses_text() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.openai_translation.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::OpenAiAudioTranslation {
                text: "bonjour le monde".to_string(),
                duration: Some(7.5),
                ..Default::default()
            });
        let provider = VoiceGenerationProviderAdapter::new(gateway.clone(), "openai");
        let mut record = sample_record();
        record.operation_type = "translation".to_string();
        let command = speech_command(
            "openai",
            "whisper-1",
            serde_json::json!({
                "audioUrl": "https://cdn.example/clip.mp3",
                "language": "fr",
                "responseFormat": "text"
            }),
        );
        let outcome = provider
            .dispatch(&record, &command, &context())
            .await
            .expect("translation dispatch succeeds");
        assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
        assert_eq!(
            outcome.results[0].preview_text.as_deref(),
            Some("bonjour le monde")
        );
        assert_eq!(outcome.usage.as_ref().unwrap().audio_seconds, 7.5);

        let request = gateway
            .last_openai_translation_request
            .lock()
            .unwrap()
            .clone()
            .expect("translation request captured");
        assert_eq!(
            request
                .file
                .additional_properties
                .get("file")
                .and_then(serde_json::Value::as_str),
            Some("https://cdn.example/clip.mp3")
        );
        assert_eq!(request.prompt.as_deref(), Some("hello world"));
        assert_eq!(request.response_format.as_deref(), Some("text"));
    }

    #[tokio::test]
    async fn speech_rejects_unknown_vendor() {
        let gateway = Arc::new(ScriptedGateway::default());
        let adapter = VoiceGenerationProviderAdapter::new(gateway, "openai");
        let command = speech_command("suno", "suno-tts", serde_json::json!({}));
        let error = adapter
            .dispatch(&sample_record(), &command, &context())
            .await
            .expect_err("unknown speech vendor must be rejected");
        assert!(error.to_string().contains("not supported"));
    }

    #[tokio::test]
    async fn omitted_openai_speech_and_transcription_models_use_active_catalog_ids() {
        let gateway = Arc::new(ScriptedGateway::default());
        *gateway.openai_speech.lock().unwrap() = Some(vec![1u8]);
        *gateway.openai_transcription.lock().unwrap() =
            Some(cloudrouter_open_sdk::models::OpenAiAudioTranscription {
                text: "hello".to_string(),
                ..Default::default()
            });
        let provider = VoiceGenerationProviderAdapter::new(gateway.clone(), "openai");

        provider
            .dispatch(
                &sample_record(),
                &speech_command("openai", "", serde_json::json!({ "voice": "alloy" })),
                &context(),
            )
            .await
            .expect("speech dispatch succeeds");
        assert_eq!(
            gateway
                .last_openai_speech_request
                .lock()
                .unwrap()
                .as_ref()
                .expect("speech request captured")
                .model,
            "gpt-audio-1.5"
        );

        let mut record = sample_record();
        record.operation_type = "transcription".to_string();
        provider
            .dispatch(
                &record,
                &speech_command(
                    "openai",
                    "",
                    serde_json::json!({ "audioUrl": "https://cdn.example/clip.mp3" }),
                ),
                &context(),
            )
            .await
            .expect("transcription dispatch succeeds");
        assert_eq!(
            gateway
                .last_openai_transcription_request
                .lock()
                .unwrap()
                .as_ref()
                .expect("transcription request captured")
                .model,
            "gpt-transcribe"
        );
    }
}
