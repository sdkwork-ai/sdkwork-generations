//! Speech provider/model/voice option projection for the multimodal skill.

use std::collections::{BTreeMap, BTreeSet};

use crate::config::GenerationsConfig;
use crate::context::GenerationsRequestContext;
use crate::error::GenerationsError;
use crate::ports::{
    SpeechDefaults, SpeechModelOption, SpeechOptions, SpeechProviderOption, SpeechVoiceOption,
};
use crate::service::generations_service::GenerationsServiceState;

#[derive(Default)]
struct ModelAccumulator {
    default: bool,
    voice_ids: BTreeSet<String>,
}

fn normalize_vendor(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "bytedance" | "byte_dance" | "volces" | "ark" | "doubao" | "seedream" | "seedance" => {
            "volcengine".to_owned()
        }
        "eleven-labs" | "11labs" => "elevenlabs".to_owned(),
        "google" | "gemini" | "veo" => "nano-banana".to_owned(),
        other => other.to_owned(),
    }
}

fn default_model_for(vendor: &str) -> &'static str {
    match vendor {
        "elevenlabs" => "eleven_multilingual_v2",
        "minimax" => "speech-2.6-hd",
        "volcengine" | "jimeng" => "doubao-tts",
        _ => "gpt-audio-1.5",
    }
}

/// Build the speech options document for the current caller.
pub async fn speech_options(
    state: &GenerationsServiceState,
    context: &GenerationsRequestContext,
) -> Result<SpeechOptions, GenerationsError> {
    let Some(catalog) = state.speech_catalog() else {
        return Err(GenerationsError::Provider(
            "speech voice catalog is not configured on this deployment".to_owned(),
        ));
    };
    let voices = catalog.list_speech_voices(context.caller()).await?;
    Ok(project_speech_options(state.config(), &voices))
}

/// Pure projection kept separate so defaults and grouping are unit-testable.
pub fn project_speech_options(
    config: &GenerationsConfig,
    voices: &[SpeechVoiceOption],
) -> SpeechOptions {
    let mut providers: BTreeMap<String, BTreeMap<String, ModelAccumulator>> = BTreeMap::new();
    for voice in voices {
        let models = providers.entry(voice.vendor.clone()).or_default();
        for catalog_key in &voice.bound_models {
            let accumulator = models.entry(catalog_key.clone()).or_default();
            if voice.default_for_models.contains(catalog_key) {
                accumulator.default = true;
            }
            if voice.selectable {
                accumulator.voice_ids.insert(voice.voice_id.clone());
            }
        }
    }

    let default_vendor = config
        .voice_default_vendor
        .as_deref()
        .map(normalize_vendor)
        .filter(|vendor| !vendor.is_empty())
        .unwrap_or_else(|| "openai".to_owned());
    let default_model = config
        .voice_default_model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .unwrap_or_else(|| default_model_for(&default_vendor))
        .to_owned();
    let default_model_catalog = {
        let vendor_models = providers.get(&default_vendor);
        vendor_models
            .and_then(|models| {
                models
                    .keys()
                    .find(|key| {
                        *key == &default_model
                            || key.rsplit('/').next() == Some(default_model.as_str())
                    })
                    .cloned()
            })
            .unwrap_or_else(|| format!("{default_vendor}/{default_model}"))
    };

    let mut selected_voice: Option<&SpeechVoiceOption> = None;
    if let Some(configured) = config
        .voice_default_voice_id
        .as_deref()
        .map(str::trim)
        .filter(|voice| !voice.is_empty())
    {
        selected_voice = voices.iter().find(|voice| {
            voice.selectable
                && voice.vendor == default_vendor
                && (voice.voice_id == configured || voice.catalog_key == configured)
        });
    }
    if selected_voice.is_none() {
        selected_voice = voices.iter().find(|voice| {
            voice.selectable
                && voice.vendor == default_vendor
                && voice.default_for_models.contains(&default_model_catalog)
        });
    }
    if selected_voice.is_none() {
        selected_voice = voices
            .iter()
            .find(|voice| voice.selectable && voice.vendor == default_vendor);
    }
    let defaults = SpeechDefaults {
        vendor: (!default_vendor.is_empty()).then(|| default_vendor.clone()),
        model: (!default_model.is_empty()).then(|| default_model.clone()),
        voice_id: selected_voice
            .map(|voice| voice.voice_id.clone())
            .or_else(|| {
                config
                    .voice_default_voice_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|voice| !voice.is_empty())
                    .map(str::to_owned)
            }),
        voice_catalog_key: selected_voice.map(|voice| voice.catalog_key.clone()),
    };

    let providers = providers
        .into_iter()
        .map(|(vendor, models)| SpeechProviderOption {
            default: vendor == default_vendor,
            vendor,
            models: models
                .into_iter()
                .map(|(catalog_key, accumulator)| SpeechModelOption {
                    model: catalog_key
                        .rsplit_once('/')
                        .map(|(_, model)| model.to_owned())
                        .unwrap_or_else(|| catalog_key.clone()),
                    catalog_key,
                    default: accumulator.default,
                    voice_ids: accumulator.voice_ids.into_iter().collect(),
                })
                .collect(),
        })
        .collect();
    SpeechOptions {
        defaults,
        providers,
        voices: voices.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::SpeechVoiceOption;

    fn voice(vendor: &str, voice_id: &str, selectable: bool) -> SpeechVoiceOption {
        SpeechVoiceOption {
            id: format!("{vendor}/{voice_id}"),
            catalog_key: format!("{vendor}/{voice_id}"),
            voice_id: voice_id.to_owned(),
            display_name: voice_id.to_owned(),
            vendor_code: vendor.to_owned(),
            vendor: vendor.to_owned(),
            voice_kind: "builtin".to_owned(),
            provisioning_mode: "static".to_owned(),
            bound_models: vec![format!("{vendor}/tts-model")],
            default_for_models: vec![format!("{vendor}/tts-model")],
            selectable,
            ..Default::default()
        }
    }

    #[test]
    fn defaults_pick_configured_provider_model_and_default_voice() {
        let voices = vec![
            voice("openai", "alloy", true),
            voice("elevenlabs", "_catalog_dynamic", false),
        ];
        let config = GenerationsConfig {
            voice_default_vendor: Some("openai".to_owned()),
            voice_default_model: Some("tts-model".to_owned()),
            ..Default::default()
        };
        let options = project_speech_options(&config, &voices);
        assert_eq!(options.defaults.vendor.as_deref(), Some("openai"));
        assert_eq!(options.defaults.model.as_deref(), Some("tts-model"));
        assert_eq!(options.defaults.voice_id.as_deref(), Some("alloy"));
        assert_eq!(
            options.defaults.voice_catalog_key.as_deref(),
            Some("openai/alloy")
        );
        let openai = options
            .providers
            .iter()
            .find(|p| p.vendor == "openai")
            .unwrap();
        assert!(openai.default);
        assert_eq!(openai.models[0].catalog_key, "openai/tts-model");
        assert!(
            !voices
                .iter()
                .find(|v| v.vendor == "elevenlabs")
                .unwrap()
                .selectable
        );
    }

    #[test]
    fn configured_dynamic_vendor_requires_a_concrete_voice_id() {
        let voices = vec![voice("elevenlabs", "_catalog_dynamic", false)];
        let config = GenerationsConfig {
            voice_default_vendor: Some("elevenlabs".to_owned()),
            voice_default_model: Some("eleven_multilingual_v2".to_owned()),
            ..Default::default()
        };
        let options = project_speech_options(&config, &voices);
        assert_eq!(options.defaults.vendor.as_deref(), Some("elevenlabs"));
        assert_eq!(options.defaults.voice_id, None);
        let elevenlabs = options
            .providers
            .iter()
            .find(|p| p.vendor == "elevenlabs")
            .unwrap();
        assert_eq!(elevenlabs.models.len(), 1);
        assert!(elevenlabs.models[0].voice_ids.is_empty());
    }
}
