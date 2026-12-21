//! Cloud Router speech voice catalog adapter.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use cloudrouter_open_sdk::models::OpenAiVoice;
use sdkwork_intelligence_generations_service::error::GenerationsError;
use sdkwork_intelligence_generations_service::ports::{SpeechCatalogPort, SpeechVoiceOption};
use sdkwork_utils_rust::caller_identity::CallerCredentials;

use crate::gateway::{CloudRouterMediaGateway, GatewaySettings, MediaSdkGateway};
use crate::media_sdk_error;
use crate::vendor::normalize_vendor;

/// Speech vendors wired by the generations voice adapter.
pub const SPEECH_ADAPTER_VENDORS: &[&str] = &[
    "openai",
    "elevenlabs",
    "minimax",
    "volcengine",
    "jimeng",
    "alibaba",
    "bytedance",
];

/// Voice catalog backed by the Cloud Router `GET /v1/audio/voices` endpoint.
pub struct CloudRouterSpeechCatalog {
    gateway: Arc<dyn MediaSdkGateway>,
}

impl CloudRouterSpeechCatalog {
    /// Build from an already configured media gateway.
    pub fn new(gateway: Arc<dyn MediaSdkGateway>) -> Self {
        Self { gateway }
    }

    /// Build from the process gateway settings (same registry-first settings as
    /// the generation providers).
    pub fn from_env() -> Result<Self, String> {
        let gateway = CloudRouterMediaGateway::new(&GatewaySettings::from_env())
            .map_err(|error| error.to_string())?;
        Ok(Self::new(Arc::new(gateway)))
    }
}

fn metadata_value<'a>(values: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    values
        .get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn metadata_list(values: &HashMap<String, String>, key: &str) -> Vec<String> {
    metadata_value(values, key)
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn voice_option(voice: OpenAiVoice) -> Option<SpeechVoiceOption> {
    let metadata = voice.metadata.unwrap_or_default();
    let vendor_code = metadata_value(&metadata, "vendorCode")?.to_owned();
    // Seed TTS voices belong to the dedicated `/bytedance/.../tts` surface,
    // which is separate from the OpenAI-shaped Volcengine Ark speech endpoint.
    // Keep every ByteDance spelling on the `bytedance` provider.
    let vendor = if matches!(
        vendor_code.trim().to_ascii_lowercase().as_str(),
        "bytedance" | "byte_dance" | "byte-dance"
    ) {
        "bytedance".to_string()
    } else {
        normalize_vendor(&vendor_code)
    };
    if !SPEECH_ADAPTER_VENDORS.contains(&vendor.as_str()) {
        return None;
    }
    let catalog_key = metadata_value(&metadata, "catalogKey")
        .map(str::to_owned)
        .unwrap_or_else(|| voice.id.clone());
    let voice_id = metadata_value(&metadata, "voiceId")
        .map(str::to_owned)
        .or_else(|| voice.id.split_once('/').map(|(_, id)| id.to_owned()))
        .unwrap_or_else(|| voice.id.clone());
    let display_name = voice
        .name
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| voice_id.clone());
    Some(SpeechVoiceOption {
        id: voice.id,
        catalog_key,
        voice_id,
        display_name,
        vendor_code,
        vendor,
        voice_kind: metadata_value(&metadata, "voiceKind")
            .unwrap_or("neural")
            .to_owned(),
        provisioning_mode: metadata_value(&metadata, "provisioningMode")
            .unwrap_or("static")
            .to_owned(),
        primary_locale: metadata_value(&metadata, "primaryLocale").map(str::to_owned),
        gender: metadata_value(&metadata, "gender").map(str::to_owned),
        styles: metadata_list(&metadata, "styles"),
        roles: metadata_list(&metadata, "roles"),
        preview_audio_url: metadata_value(&metadata, "previewAudioUrl").map(str::to_owned),
        vendor_list_endpoint: metadata_value(&metadata, "vendorListEndpoint").map(str::to_owned),
        wire_parameter: metadata_value(&metadata, "wireParameter").map(str::to_owned),
        bound_models: metadata_list(&metadata, "boundModels"),
        default_for_models: metadata_list(&metadata, "defaultForModels"),
        selectable: metadata_value(&metadata, "selectable")
            .map(|value| value.eq_ignore_ascii_case("true"))
            .unwrap_or(true),
        dynamic_library: metadata_value(&metadata, "dynamicLibrary")
            .map(|value| value.eq_ignore_ascii_case("true"))
            .unwrap_or(false),
    })
}

#[async_trait]
impl SpeechCatalogPort for CloudRouterSpeechCatalog {
    async fn list_speech_voices(
        &self,
        caller: &CallerCredentials,
    ) -> Result<Vec<SpeechVoiceOption>, GenerationsError> {
        let gateway = if caller.is_empty() {
            Arc::clone(&self.gateway)
        } else {
            self.gateway.with_caller(caller)
        };
        let list = gateway.list_audio_voices().await.map_err(media_sdk_error)?;
        Ok(list.data.into_iter().filter_map(voice_option).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cloudrouter_open_sdk::models::OpenAiVoice;
    use std::collections::HashMap;

    #[test]
    fn voice_metadata_maps_vendor_alias_and_bound_models() {
        let voice = OpenAiVoice {
            id: "openai/alloy".to_string(),
            name: Some("Alloy".to_string()),
            object: "voice".to_string(),
            metadata: Some(HashMap::from([
                ("vendorCode".to_string(), "openai".to_string()),
                ("catalogKey".to_string(), "openai/alloy".to_string()),
                ("voiceId".to_string(), "alloy".to_string()),
                ("voiceKind".to_string(), "builtin".to_string()),
                ("provisioningMode".to_string(), "static".to_string()),
                (
                    "boundModels".to_string(),
                    "openai/gpt-4o-mini-tts,openai/tts-1-hd".to_string(),
                ),
                (
                    "defaultForModels".to_string(),
                    "openai/gpt-4o-mini-tts".to_string(),
                ),
                ("selectable".to_string(), "true".to_string()),
            ])),
            ..Default::default()
        };
        let option = voice_option(voice).expect("openai voice maps");
        assert_eq!(option.vendor, "openai");
        assert_eq!(option.voice_id, "alloy");
        assert_eq!(option.bound_models.len(), 2);
        assert_eq!(option.default_for_models, ["openai/gpt-4o-mini-tts"]);
        assert!(option.selectable);
    }

    #[test]
    fn byte_dance_voice_stays_on_the_bytedance_speech_provider() {
        let voice = OpenAiVoice {
            id: "bytedance/_catalog_dynamic".to_string(),
            object: "voice".to_string(),
            metadata: Some(HashMap::from([
                ("vendorCode".to_string(), "bytedance".to_string()),
                ("voiceId".to_string(), "_catalog_dynamic".to_string()),
                ("dynamicLibrary".to_string(), "true".to_string()),
                ("selectable".to_string(), "false".to_string()),
            ])),
            ..Default::default()
        };
        let option = voice_option(voice).expect("dynamic speech library maps");
        assert_eq!(option.vendor, "bytedance");
        assert!(option.dynamic_library);
        assert!(!option.selectable);
    }
}
