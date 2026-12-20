//! Speech voice-catalog port and option DTOs.

use async_trait::async_trait;
use sdkwork_utils_rust::caller_identity::CallerCredentials;
use serde::{Deserialize, Serialize};

use crate::error::GenerationsError;

/// One selectable speech voice returned by the Cloud Router voice catalog.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SpeechVoiceOption {
    pub id: String,
    pub catalog_key: String,
    pub voice_id: String,
    pub display_name: String,
    pub vendor_code: String,
    pub vendor: String,
    pub voice_kind: String,
    pub provisioning_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_locale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gender: Option<String>,
    #[serde(default)]
    pub styles: Vec<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_audio_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_list_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_parameter: Option<String>,
    #[serde(default)]
    pub bound_models: Vec<String>,
    #[serde(default)]
    pub default_for_models: Vec<String>,
    /// False for a vendor-managed library placeholder such as `_catalog_dynamic`.
    /// Those entries identify provider/model availability but are not themselves
    /// wire-selectable voices.
    #[serde(default)]
    pub selectable: bool,
    #[serde(default)]
    pub dynamic_library: bool,
}

/// One speech model bound to a provider.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SpeechModelOption {
    pub catalog_key: String,
    pub model: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub voice_ids: Vec<String>,
}

/// One speech provider (vendor) option.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SpeechProviderOption {
    pub vendor: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub models: Vec<SpeechModelOption>,
}

/// Backend-selected defaults returned together with the option lists.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SpeechDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_catalog_key: Option<String>,
}

/// Speech provider, model, voice and default options for a picker or skill.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SpeechOptions {
    pub defaults: SpeechDefaults,
    #[serde(default)]
    pub providers: Vec<SpeechProviderOption>,
    #[serde(default)]
    pub voices: Vec<SpeechVoiceOption>,
}

/// Voice catalog lookup used by the speech options endpoint.
#[async_trait]
pub trait SpeechCatalogPort: Send + Sync {
    /// Read the voice catalog for this caller.
    async fn list_speech_voices(
        &self,
        caller: &CallerCredentials,
    ) -> Result<Vec<SpeechVoiceOption>, GenerationsError>;
}
