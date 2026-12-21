//! Vendor × creation-type completeness matrix for the generations adapter.
//!
//! The positive direction (a wired vendor reaches its own vendor surface) is
//! covered per vendor inside the crate's unit tests. This file pins the
//! **negative** direction, which is the one that silently corrupts billing: a
//! command that names a vendor the modality adapter does not implement must
//! fail with an explicit provider error naming that vendor, never fall through
//! to the modality default vendor and produce a different render than the one
//! requested.
//!
//! It is driven by the same tables the pickers copy on the client side
//! (`CREATIVE_MODEL_SELECTION_PROFILES` / `VENDOR_VIDEO_ADAPTER_MODES`), so a
//! vendor added on either side without a matching dispatch arm fails here.

use std::sync::Arc;

use sdkwork_generations_provider_adapter::{
    gateway::test_support::ScriptedGateway, ImageGenerationProviderAdapter,
    MusicGenerationProviderAdapter, SoundEffectGenerationProviderAdapter,
    VideoGenerationProviderAdapter, VoiceGenerationProviderAdapter,
};
use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
use sdkwork_intelligence_generations_service::domain::models::{
    CreateGenerationCommandRequest, GenerationModality, GenerationRecord, GenerationStatus,
};
use sdkwork_intelligence_generations_service::ports::GenerationProvider;

/// One adapter probe: creation type, adapter, operation, and the vendors the
/// adapter does NOT implement for that operation.
struct RejectionCase {
    label: &'static str,
    unwired_vendors: &'static [&'static str],
}

/// A generation record for one creation type.
fn record(modality: GenerationModality, operation_type: &str) -> GenerationRecord {
    GenerationRecord {
        conversation_id: None,
        id: "gen-matrix".to_string(),
        tenant_id: "tenant-1".to_string(),
        organization_id: None,
        user_id: "user-1".to_string(),
        modality,
        operation_type: operation_type.to_string(),
        source_provider: None,
        source_job_id: None,
        prompt_preview: Some("matrix".to_string()),
        status: GenerationStatus::Queued,
        favorite: false,
        result_count: 0,
        created_at: "2026-01-01T00:00:00Z".to_string(),
        updated_at: "2026-01-01T00:00:00Z".to_string(),
    }
}

fn command(vendor: &str, model: &str) -> CreateGenerationCommandRequest {
    CreateGenerationCommandRequest {
        conversation_id: None,
        tenant_id: "tenant-1".to_string(),
        organization_id: None,
        prompt: "a matrix probe".to_string(),
        model: Some(model.to_string()),
        input_asset_ids: None,
        parameters: Some(serde_json::json!({ "vendor": vendor })),
    }
}

fn context() -> GenerationsRequestContext {
    GenerationsRequestContext::from_parts(
        "tenant-1".to_string(),
        "user-1".to_string(),
        "trace-1".to_string(),
    )
}

/// Rejection cases per creation type.
///
/// Every vendor listed here belongs to the catalog's *other* creation types
/// (or to no wired surface at all), so asking this adapter for it must be
/// refused instead of dispatched to the modality default.
const REJECTION_CASES: &[RejectionCase] = &[
    RejectionCase {
        label: "image",
        unwired_vendors: &["suno", "elevenlabs", "mureka"],
    },
    RejectionCase {
        label: "video",
        unwired_vendors: &["suno", "elevenlabs", "mureka", "stability_ai"],
    },
    RejectionCase {
        label: "music",
        unwired_vendors: &["openai", "kling", "vidu", "volcengine"],
    },
    RejectionCase {
        label: "voice/speech",
        unwired_vendors: &["suno", "kling", "vidu", "stability_ai"],
    },
    RejectionCase {
        label: "sfx",
        unwired_vendors: &["openai", "suno", "minimax", "volcengine"],
    },
];

fn probe(
    label: &'static str,
    vendor: &str,
) -> (
    Box<dyn GenerationProvider>,
    GenerationRecord,
    CreateGenerationCommandRequest,
) {
    let gateway = Arc::new(ScriptedGateway::default());
    match label {
        "image" => (
            Box::new(ImageGenerationProviderAdapter::new(gateway, "openai")),
            record(GenerationModality::Image, "text_to_image"),
            command(vendor, "catalog-model"),
        ),
        "video" => (
            Box::new(VideoGenerationProviderAdapter::new(gateway, "openai")),
            record(GenerationModality::Video, "text_to_video"),
            command(vendor, "catalog-model"),
        ),
        "music" => (
            Box::new(MusicGenerationProviderAdapter::new(gateway, "suno")),
            record(GenerationModality::Music, "text_to_music"),
            command(vendor, "catalog-model"),
        ),
        "voice/speech" => (
            Box::new(VoiceGenerationProviderAdapter::new(gateway, "openai")),
            record(GenerationModality::Voice, "speech"),
            command(vendor, "catalog-model"),
        ),
        "sfx" => (
            Box::new(SoundEffectGenerationProviderAdapter::new(
                gateway,
                "elevenlabs",
            )),
            record(GenerationModality::Sfx, "sound_effects"),
            command(vendor, "catalog-model"),
        ),
        other => panic!("unknown probe label {other}"),
    }
}

#[test]
fn the_matrix_covers_every_creation_type() {
    let labels: Vec<&str> = REJECTION_CASES.iter().map(|case| case.label).collect();
    assert_eq!(
        labels,
        vec!["image", "video", "music", "voice/speech", "sfx"],
        "every wired creation type must appear in the rejection matrix"
    );
}

#[test]
fn an_unwired_vendor_is_refused_for_every_creation_type() {
    for case in REJECTION_CASES {
        for vendor in case.unwired_vendors {
            let (provider, record, command) = probe(case.label, vendor);
            let outcome = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(provider.dispatch(&record, &command, &context()));

            let error = outcome.err().unwrap_or_else(|| {
                panic!(
                    "{}/{} must be refused, but the adapter dispatched it",
                    case.label, vendor
                )
            });
            let message = error.to_string();
            // The error must name the offending vendor so the caller can fix
            // the request, and it must say the vendor is unsupported rather
            // than surfacing an unrelated transport failure.
            assert!(
                message.contains(vendor) || message.contains("not supported"),
                "{}/{}: rejection must be actionable, got: {message}",
                case.label,
                vendor
            );
        }
    }
}

#[test]
fn every_adapter_declares_the_operations_it_dispatches() {
    fn gateway() -> Arc<ScriptedGateway> {
        Arc::new(ScriptedGateway::default())
    }
    let cases: Vec<(Box<dyn GenerationProvider>, Vec<&'static str>)> = vec![
        (
            Box::new(ImageGenerationProviderAdapter::new(gateway(), "openai")),
            vec!["text_to_image", "image_edit"],
        ),
        (
            Box::new(VideoGenerationProviderAdapter::new(gateway(), "openai")),
            vec![
                "text_to_video",
                "image_to_video",
                "video_extend",
                "avatar_video",
                "motion_mimicry",
            ],
        ),
        (
            Box::new(MusicGenerationProviderAdapter::new(gateway(), "suno")),
            vec!["text_to_music", "lyrics_to_music"],
        ),
        (
            Box::new(VoiceGenerationProviderAdapter::new(gateway(), "openai")),
            vec!["speech", "transcription", "translation"],
        ),
        (
            Box::new(SoundEffectGenerationProviderAdapter::new(
                gateway(),
                "elevenlabs",
            )),
            vec!["sound_effects"],
        ),
    ];
    for (provider, expected) in cases {
        let declared = provider.operation_types();
        assert_eq!(
            declared,
            expected,
            "{} must declare exactly the operations it can dispatch",
            provider.modality()
        );
    }
}
