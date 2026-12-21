//! Vendor adapters for sdkwork-generations.
//!
//! Every adapter implements [`sdkwork_intelligence_generations_service::ports::GenerationProvider`]
//! and calls vendor open APIs through the generated cloudrouter Rust SDK
//! (`cloudrouter_open_sdk::SdkworkAiClient`). Vendor surfaces that are not yet
//! bound in the generated SDK (Kling image generation, Volcengine image
//! generation, Google Veo video generation) travel through the SDK's
//! authenticated HTTP transport with typed request/response models owned by
//! this crate.

pub mod gateway;
pub mod image;
pub mod music;
pub mod registry;
pub mod sfx;
pub mod speech_catalog;
pub mod usage;
pub mod vendor;
pub mod video;
pub mod voice;

pub use gateway::{CloudRouterMediaGateway, GatewaySettings, MediaSdkGateway};
pub use image::ImageGenerationProviderAdapter;
pub use music::MusicGenerationProviderAdapter;
pub use registry::{build_providers, build_providers_from_env};
pub use sfx::SoundEffectGenerationProviderAdapter;
pub use speech_catalog::CloudRouterSpeechCatalog;
pub use video::VideoGenerationProviderAdapter;
pub use voice::VoiceGenerationProviderAdapter;

use sdkwork_intelligence_generations_service::domain::models::{
    GenerationRecord, GenerationResult, GenerationStatus, GenerationTimelineEvent,
};
use sdkwork_intelligence_generations_service::error::GenerationsError;
use sdkwork_intelligence_generations_service::ports::GenerationDispatchOutcome;

/// Maps a CloudRouter SDK error into a generation provider error.
///
/// Transport failures are reported to the registry resolver so media traffic
/// participates in target demotion and failover. HTTP status errors (4xx/5xx)
/// are not reported: they say the target answered, and may be an upstream
/// provider problem rather than an unavailable gateway.
pub(crate) fn media_sdk_error(error: cloudrouter_open_sdk::SdkworkError) -> GenerationsError {
    if matches!(&error, cloudrouter_open_sdk::SdkworkError::Http(_)) {
        sdkwork_utils_rust::service_base_url::report_current_registry_failure(
            "cloudrouter",
            &error.to_string(),
        );
    }
    GenerationsError::Provider(error.to_string())
}

/// Build a dispatch outcome for a record that only changes state.
pub(crate) fn record_outcome(record: GenerationRecord) -> GenerationDispatchOutcome {
    GenerationDispatchOutcome::from_record(record)
}

/// Build a failed dispatch outcome with a terminal timeline event.
pub(crate) fn failed_outcome(
    record: &GenerationRecord,
    message: &str,
) -> GenerationDispatchOutcome {
    let mut failed = record.clone();
    failed.status = GenerationStatus::Failed;
    GenerationDispatchOutcome {
        record: failed,
        results: Vec::new(),
        timeline_events: vec![failure_event(record, message)],
        usage: None,
    }
}

/// Build a successful dispatch outcome with normalized results and usage.
pub(crate) fn succeeded_outcome(
    record: &GenerationRecord,
    results: Vec<GenerationResult>,
    usage: Option<sdkwork_intelligence_generations_service::ports::GenerationUsage>,
    extra_events: Vec<GenerationTimelineEvent>,
) -> GenerationDispatchOutcome {
    let mut succeeded = record.clone();
    succeeded.status = GenerationStatus::Succeeded;
    succeeded.result_count = results.len() as i32;
    GenerationDispatchOutcome {
        record: succeeded,
        results,
        timeline_events: extra_events,
        usage,
    }
}

/// Build a pending (async task) dispatch outcome.
pub(crate) fn pending_outcome(
    record: &GenerationRecord,
    task_id: &str,
    events: Vec<GenerationTimelineEvent>,
) -> GenerationDispatchOutcome {
    let mut pending = record.clone();
    pending.status = GenerationStatus::Running;
    let task_id = task_id.trim();
    if !task_id.is_empty() {
        pending.source_job_id = Some(task_id.to_string());
    }
    GenerationDispatchOutcome {
        record: pending,
        results: Vec::new(),
        timeline_events: events,
        usage: None,
    }
}

/// Build a canceled outcome when a vendor reports a terminal cancellation.
///
/// The polling loop only stops on a terminal status; leaving a canceled vendor
/// task as `running` would keep it polling forever.
pub(crate) fn canceled_outcome(record: &GenerationRecord) -> GenerationDispatchOutcome {
    let mut canceled = record.clone();
    canceled.status = GenerationStatus::Canceled;
    GenerationDispatchOutcome {
        record: canceled,
        results: Vec::new(),
        timeline_events: Vec::new(),
        usage: None,
    }
}

/// Timeline event describing a provider failure.
pub(crate) fn failure_event(record: &GenerationRecord, message: &str) -> GenerationTimelineEvent {
    GenerationTimelineEvent {
        // One event per provider failure: a retried generation that fails
        // again stores its own attempt history row and must also keep its own
        // timeline entry (timeline appends dedupe by id).
        id: format!("{}:provider-failed:{}", record.id, uuid::Uuid::new_v4()),
        generation_id: record.id.clone(),
        event_type: "generation.provider_failed".to_string(),
        message: Some(message.to_string()),
        payload: None,
        created_at: now_iso(),
    }
}

/// Timeline event describing an accepted async provider task.
pub(crate) fn task_event(record: &GenerationRecord, task_id: &str) -> GenerationTimelineEvent {
    GenerationTimelineEvent {
        // A retry creates a new provider task; its acceptance event must not
        // collide with the task event of an earlier attempt.
        id: format!("{}:provider-task:{}", record.id, uuid::Uuid::new_v4()),
        generation_id: record.id.clone(),
        event_type: "generation.provider_task".to_string(),
        message: Some(format!("provider task {task_id} accepted")),
        payload: Some(serde_json::json!({ "taskId": task_id })),
        created_at: now_iso(),
    }
}

/// Normalize a provider task status into the generation status enum.
///
/// Vendor vocabularies differ: Kling reports `succeed`, OpenAI reports
/// `completed`, nano-banana reports `success`; all three must reach the
/// terminal succeeded state.
pub(crate) fn status_from_vendor(status: Option<&str>) -> GenerationStatus {
    match status
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("succeeded") | Some("succeed") | Some("completed") | Some("success")
        | Some("complete") | Some("done") | Some("finished") | Some("ready") => {
            GenerationStatus::Succeeded
        }
        Some("failed") | Some("fail") | Some("error") | Some("expired") | Some("timeout")
        | Some("timed_out") | Some("timedout") => GenerationStatus::Failed,
        Some("canceled") | Some("cancelled") => GenerationStatus::Canceled,
        Some("queued") | Some("pending") | Some("submitted") | Some("created")
        | Some("queueing") | Some("preparing") => GenerationStatus::Queued,
        _ => GenerationStatus::Running,
    }
}

/// Current UTC timestamp in RFC 3339 format.
pub(crate) fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Render a vendor task error into a human-readable message.
pub(crate) fn task_error_message(
    error: &cloudrouter_open_sdk::models::ProviderTaskError,
) -> String {
    match (error.code.as_deref(), error.message.as_deref()) {
        (Some(code), Some(message)) => format!("{code}: {message}"),
        (Some(code), None) => code.to_string(),
        (None, Some(message)) => message.to_string(),
        (None, None) => "unknown vendor task error".to_string(),
    }
}

/// Append a vendor error code to a terminal task diagnostic.
///
/// Some vendor query responses carry only an `err_code` (Vidu) instead of a
/// structured error message. Preserve the code so the timeline names the
/// upstream rejection rather than a generic "task failed".
pub(crate) fn vendor_failure_message(base: &str, code: Option<&str>) -> String {
    match code.map(str::trim).filter(|value| !value.is_empty()) {
        Some(code) => format!("{base}: {code}"),
        None => base.to_string(),
    }
}

/// Copies the resolved vendor onto the record so the refresh path routes
/// polling to the surface that dispatched the task.
pub(crate) fn with_resolved_vendor(record: &GenerationRecord, vendor: &str) -> GenerationRecord {
    let mut resolved = record.clone();
    resolved.source_provider = Some(vendor.to_string());
    resolved
}

#[cfg(test)]
mod timeline_event_id_tests {
    use super::*;
    use sdkwork_intelligence_generations_service::domain::models::{
        GenerationModality, GenerationRecord, GenerationStatus,
    };

    fn record() -> GenerationRecord {
        GenerationRecord {
            id: "gen-1".to_string(),
            tenant_id: "t".to_string(),
            organization_id: None,
            conversation_id: None,
            user_id: "u".to_string(),
            modality: GenerationModality::Image,
            operation_type: "text_to_image".to_string(),
            source_provider: None,
            source_job_id: None,
            prompt_preview: None,
            status: GenerationStatus::Running,
            favorite: false,
            result_count: 0,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn retried_provider_events_keep_unique_timeline_ids() {
        let record = record();
        assert_ne!(
            task_event(&record, "task-1").id,
            task_event(&record, "task-2").id,
            "a retry's new provider task must not be deduped against the old task event"
        );
        assert_ne!(
            failure_event(&record, "first failure").id,
            failure_event(&record, "second failure").id,
            "a retried generation that fails again must keep its own failure event"
        );
        assert_ne!(
            failure_event(&record, "same message").id,
            failure_event(&record, "same message").id,
            "two failures with identical text still produce distinct events"
        );
    }
}
