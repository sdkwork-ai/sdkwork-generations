//! Runtime configuration for the generations service.

use std::collections::HashMap;
use std::sync::Arc;

/// Per-provider configuration bag.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ProviderConfig {
    /// Provider implementation identifier.
    pub provider: Option<String>,
    /// Arbitrary provider-specific settings.
    pub settings: Option<HashMap<String, serde_json::Value>>,
}

/// Generations service configuration.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GenerationsConfig {
    /// Deployment-level permission for automatic saving. It defaults to false
    /// and, even when enabled, a generation is only auto-saved when its
    /// storage-center delivery policy is `to_drive` (the caller purchased the
    /// storage capability and enabled auto-save). Otherwise the result keeps
    /// its provider URL and the user saves it manually.
    #[serde(default = "default_auto_save")]
    pub auto_save_to_assets: bool,

    /// Default asset project id for auto-saved generations.
    #[serde(default)]
    pub default_asset_project_id: Option<String>,

    /// Image generation provider configuration.
    #[serde(default)]
    pub image_provider: Option<ProviderConfig>,

    /// Video generation provider configuration.
    #[serde(default)]
    pub video_provider: Option<ProviderConfig>,

    /// Music generation provider configuration.
    #[serde(default)]
    pub music_provider: Option<ProviderConfig>,

    /// Sound effects generation provider configuration.
    #[serde(default)]
    pub sfx_provider: Option<ProviderConfig>,

    /// Voice generation provider configuration (speech, transcription, translation).
    #[serde(default)]
    pub voice_provider: Option<ProviderConfig>,

    /// Backend-selected default speech vendor (`GENERATIONS_VOICE_DEFAULT_VENDOR`).
    #[serde(default)]
    pub voice_default_vendor: Option<String>,

    /// Backend-selected default speech model (`GENERATIONS_VOICE_DEFAULT_MODEL`).
    #[serde(default)]
    pub voice_default_model: Option<String>,

    /// Backend-selected default speech voice id (`GENERATIONS_VOICE_DEFAULT_VOICE_ID`).
    #[serde(default)]
    pub voice_default_voice_id: Option<String>,
}

fn default_auto_save() -> bool {
    false
}

impl Default for GenerationsConfig {
    fn default() -> Self {
        Self {
            auto_save_to_assets: false,
            default_asset_project_id: None,
            image_provider: None,
            video_provider: None,
            music_provider: None,
            sfx_provider: None,
            voice_provider: None,
            voice_default_vendor: None,
            voice_default_model: None,
            voice_default_voice_id: None,
        }
    }
}

impl GenerationsConfig {
    /// Load configuration from environment variables.
    pub fn from_env() -> Self {
        Self {
            auto_save_to_assets: std::env::var("GENERATIONS_AUTO_SAVE_TO_ASSETS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(false),
            default_asset_project_id: std::env::var("GENERATIONS_DEFAULT_ASSET_PROJECT_ID").ok(),
            image_provider: load_provider_config("IMAGE_PROVIDER"),
            video_provider: load_provider_config("VIDEO_PROVIDER"),
            music_provider: load_provider_config("MUSIC_PROVIDER"),
            sfx_provider: load_provider_config("SFX_PROVIDER"),
            voice_provider: load_provider_config("VOICE_PROVIDER"),
            voice_default_vendor: env_non_empty("GENERATIONS_VOICE_DEFAULT_VENDOR"),
            voice_default_model: env_non_empty("GENERATIONS_VOICE_DEFAULT_MODEL"),
            voice_default_voice_id: env_non_empty("GENERATIONS_VOICE_DEFAULT_VOICE_ID")
                .or_else(|| env_non_empty("GENERATIONS_VOICE_DEFAULT_VOICE")),
        }
    }
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Load a named provider configuration from env var prefix.
fn load_provider_config(prefix: &str) -> Option<ProviderConfig> {
    let provider = std::env::var(format!("GENERATIONS_{prefix}_PROVIDER")).ok()?;
    Some(ProviderConfig {
        provider: Some(provider),
        settings: None,
    })
}

/// Shared configuration type alias.
pub type SharedGenerationsConfig = Arc<GenerationsConfig>;
