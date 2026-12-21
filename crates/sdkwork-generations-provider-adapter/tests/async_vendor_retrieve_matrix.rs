//! Async vendor × result-query matrix for the generations adapter.
//!
//! Some vendors answer a create with a task id and expose the render only
//! through a second, vendor-specific query surface (Kling `/v1/tasks/{id}`,
//! Vidu `/ent/v2/tasks/{id}/creations`, Volcengine
//! `/api/v3/contents/generations/tasks/{id}`, OpenAI `/v1/videos/{id}`, Veo
//! `models/{model}/operations/{id}`, Suno task query, Mureka song query).
//!
//! `vendor_dispatch_matrix.rs` pins the negative direction (an unwired vendor is
//! refused). This file pins the positive async contract for every wired vendor:
//!
//! 1. a create that answers a task id persists it on `source_job_id` and leaves
//!    the record `running`, so the refresh path can find the task again;
//! 2. a create that answers **no** task id fails instead of persisting a
//!    `running` record that `retrieve` can never poll;
//! 3. the query surface maps every vendor terminal state (in-progress,
//!    succeeded, failed, canceled) onto the generation status, and a terminal
//!    success without media is a failure rather than an empty success.
//!
//! Every case drives the real adapter code through the scripted gateway, so a
//! vendor whose create/query wiring drifts from the others fails here.

use std::sync::Arc;

use sdkwork_generations_provider_adapter::gateway::test_support::ScriptedGateway;
use sdkwork_generations_provider_adapter::{
    ImageGenerationProviderAdapter, MusicGenerationProviderAdapter,
    VideoGenerationProviderAdapter,
};
use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
use sdkwork_intelligence_generations_service::domain::models::{
    CreateGenerationCommandRequest, GenerationModality, GenerationRecord, GenerationStatus,
};
use sdkwork_intelligence_generations_service::ports::GenerationProvider;

fn record(modality: GenerationModality, operation_type: &str) -> GenerationRecord {
    GenerationRecord {
        conversation_id: None,
        id: "gen-async".to_string(),
        tenant_id: "tenant-1".to_string(),
        organization_id: None,
        user_id: "user-1".to_string(),
        modality,
        operation_type: operation_type.to_string(),
        source_provider: None,
        source_job_id: None,
        prompt_preview: Some("async matrix".to_string()),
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
        prompt: "an async matrix probe".to_string(),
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

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn pending_record(record: &GenerationRecord, vendor: &str, task_id: &str) -> GenerationRecord {
    let mut pending = record.clone();
    pending.status = GenerationStatus::Running;
    pending.source_provider = Some(vendor.to_string());
    pending.source_job_id = Some(task_id.to_string());
    pending
}

/// A create that answers a task id must persist it; the same record must then
/// settle through the vendor's query surface.
#[test]
fn every_async_vendor_create_persists_its_task_id() {
    let cases: Vec<(
        &'static str,
        Box<dyn Fn(Arc<ScriptedGateway>) -> Box<dyn GenerationProvider>>,
        GenerationModality,
        &'static str,
        &'static str,
        &'static str,
        fn(&ScriptedGateway, &'static str),
    )> = vec![
        (
            "kling image",
            Box::new(|gateway| Box::new(ImageGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Image,
            "text_to_image",
            "kling",
            "kling-image-task",
            |gateway, task_id| {
                *gateway.kling_image_create_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({
                        "task_id": task_id,
                        "status": "submitted",
                    }))
                    .expect("kling image task fixture"),
                );
            },
        ),
        (
            "vidu image",
            Box::new(|gateway| Box::new(ImageGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Image,
            "text_to_image",
            "vidu",
            "vidu-image-task",
            |gateway, task_id| {
                *gateway.vidu_image_task.lock().unwrap() =
                    Some(serde_json::from_value(serde_json::json!({ "task_id": task_id }))
                        .expect("vidu image task fixture"));
            },
        ),
        (
            "kling video",
            Box::new(|gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Video,
            "text_to_video",
            "kling",
            "kling-video-task",
            |gateway, task_id| {
                *gateway.kling_video_create_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({
                        "task_id": task_id,
                        "status": "submitted",
                    }))
                    .expect("kling video task fixture"),
                );
            },
        ),
        (
            "vidu video",
            Box::new(|gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Video,
            "text_to_video",
            "vidu",
            "vidu-video-task",
            |gateway, task_id| {
                *gateway.vidu_video_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({
                        "task_id": task_id,
                        "state": "created",
                    }))
                    .expect("vidu video task fixture"),
                );
            },
        ),
        (
            "volcengine video",
            Box::new(|gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Video,
            "text_to_video",
            "volcengine",
            "volc-video-task",
            |gateway, task_id| {
                *gateway.volcengine_video_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({ "id": task_id }))
                        .expect("volcengine video task fixture"),
                );
            },
        ),
        (
            "suno music",
            Box::new(|gateway| Box::new(MusicGenerationProviderAdapter::new(gateway, "suno"))),
            GenerationModality::Music,
            "text_to_music",
            "suno",
            "suno-task",
            |gateway, task_id| {
                *gateway.suno_create_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({
                        "task_id": task_id,
                        "status": "submitted",
                    }))
                    .expect("suno task fixture"),
                );
            },
        ),
        (
            "mureka music",
            Box::new(|gateway| Box::new(MusicGenerationProviderAdapter::new(gateway, "suno"))),
            GenerationModality::Music,
            "text_to_music",
            "mureka",
            "mureka-task",
            |gateway, task_id| {
                *gateway.mureka_create_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({
                        "task_id": task_id,
                        "status": "preparing",
                    }))
                    .expect("mureka task fixture"),
                );
            },
        ),
    ];

    for (label, build, modality, operation_type, vendor, task_id, script_create) in cases {
        let gateway = Arc::new(ScriptedGateway::default());
        script_create(&gateway, task_id);
        let provider = build(Arc::clone(&gateway));
        let subject = record(modality, operation_type);
        let outcome = runtime()
            .block_on(provider.dispatch(&subject, &command(vendor, "catalog-model"), &context()))
            .unwrap_or_else(|error| panic!("{label}: create must succeed, got {error}"));

        assert_eq!(
            outcome.record.status,
            GenerationStatus::Running,
            "{label}: an async create must leave the record running so the refresh path polls it"
        );
        assert_eq!(
            outcome.record.source_provider.as_deref(),
            Some(vendor),
            "{label}: the resolved vendor must be persisted so retrieve routes to the same surface"
        );
        assert_eq!(
            outcome.record.source_job_id.as_deref(),
            Some(task_id),
            "{label}: the vendor task id must be persisted; without it retrieve can never poll"
        );
        assert!(
            outcome.timeline_events.iter().any(|event| {
                event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("taskId"))
                    .and_then(|value| value.as_str())
                    == Some(task_id)
            }),
            "{label}: an accepted task must be recorded on the timeline"
        );
    }
}

/// A create that answers no task id must fail. Persisting a `running` record
/// with no `source_job_id` leaves the command pollable by nobody, so it would
/// sit in `running` forever instead of surfacing the vendor contract violation.
#[test]
fn an_async_create_without_a_task_id_fails_instead_of_stalling() {
    let cases: Vec<(
        &'static str,
        Box<dyn Fn(Arc<ScriptedGateway>) -> Box<dyn GenerationProvider>>,
        GenerationModality,
        &'static str,
        &'static str,
        fn(&ScriptedGateway),
    )> = vec![
        (
            "kling image",
            Box::new(|gateway| Box::new(ImageGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Image,
            "text_to_image",
            "kling",
            |gateway| {
                *gateway.kling_image_create_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({ "status": "submitted" }))
                        .expect("kling image task fixture"),
                );
            },
        ),
        (
            "vidu image",
            Box::new(|gateway| Box::new(ImageGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Image,
            "text_to_image",
            "vidu",
            |gateway| {
                *gateway.vidu_image_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({})).expect("empty vidu task fixture"),
                );
            },
        ),
        (
            "kling video",
            Box::new(|gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Video,
            "text_to_video",
            "kling",
            |gateway| {
                *gateway.kling_video_create_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({ "status": "submitted" }))
                        .expect("kling video task fixture"),
                );
            },
        ),
        (
            "vidu video",
            Box::new(|gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Video,
            "text_to_video",
            "vidu",
            |gateway| {
                *gateway.vidu_video_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({ "state": "created" }))
                        .expect("vidu video task fixture"),
                );
            },
        ),
        (
            "volcengine video",
            Box::new(|gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Video,
            "text_to_video",
            "volcengine",
            |gateway| {
                *gateway.volcengine_video_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({})).expect("empty volcengine fixture"),
                );
            },
        ),
        (
            "suno music",
            Box::new(|gateway| Box::new(MusicGenerationProviderAdapter::new(gateway, "suno"))),
            GenerationModality::Music,
            "text_to_music",
            "suno",
            |gateway| {
                *gateway.suno_create_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({ "status": "submitted" }))
                        .expect("suno task fixture"),
                );
            },
        ),
    ];

    for (label, build, modality, operation_type, vendor, script_create) in cases {
        let gateway = Arc::new(ScriptedGateway::default());
        script_create(&gateway);
        let provider = build(Arc::clone(&gateway));
        let subject = record(modality, operation_type);
        let result = runtime().block_on(provider.dispatch(
            &subject,
            &command(vendor, "catalog-model"),
            &context(),
        ));
        let error = result.err().unwrap_or_else(|| {
            panic!("{label}: a create without a task id must fail instead of stalling in running")
        });
        assert!(
            error.to_string().to_lowercase().contains("task"),
            "{label}: the failure must name the missing task id, got: {error}"
        );
    }
}

/// The query surface of every async vendor must map an in-progress status to a
/// still-running record that keeps the task id, a terminal success to media
/// results, a terminal failure to a failed record, and a vendor cancellation to
/// a canceled record.
#[test]
fn every_async_vendor_query_maps_its_terminal_states() {
    struct QueryCase {
        label: &'static str,
        modality: GenerationModality,
        operation_type: &'static str,
        vendor: &'static str,
        task_id: &'static str,
        provider: fn(Arc<ScriptedGateway>) -> Box<dyn GenerationProvider>,
        /// Script the query response for the requested state.
        script: fn(&ScriptedGateway, &'static str, &'static str),
    }

    fn script_kling_image(gateway: &ScriptedGateway, status: &'static str, _task: &'static str) {
        *gateway.kling_image_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "task_id": "task-1",
                "status": status,
                "images": [{
                    "url": "https://cdn.example/kling.png",
                }],
            }))
            .expect("kling image query fixture"),
        );
    }

    fn script_vidu_image(gateway: &ScriptedGateway, status: &'static str, _task: &'static str) {
        *gateway.vidu_image_creations.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "state": status,
                "creations": [{ "url": "https://cdn.example/vidu.png" }],
            }))
            .expect("vidu image query fixture"),
        );
    }

    fn script_openai_video(gateway: &ScriptedGateway, status: &'static str, _task: &'static str) {
        *gateway.openai_video_retrieve.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "id": "video-1",
                "object": "video",
                "status": status,
                "url": "https://cdn.example/openai.mp4",
            }))
            .expect("openai video query fixture"),
        );
    }

    fn script_kling_video(gateway: &ScriptedGateway, status: &'static str, _task: &'static str) {
        *gateway.kling_video_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "task_id": "task-1",
                "status": status,
                "videos": [{ "url": "https://cdn.example/kling.mp4" }],
            }))
            .expect("kling video query fixture"),
        );
    }

    fn script_vidu_video(gateway: &ScriptedGateway, status: &'static str, _task: &'static str) {
        *gateway.vidu_video_creations.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "state": status,
                "creations": [{ "url": "https://cdn.example/vidu.mp4" }],
            }))
            .expect("vidu video query fixture"),
        );
    }

    fn script_volcengine_video(
        gateway: &ScriptedGateway,
        status: &'static str,
        _task: &'static str,
    ) {
        *gateway.volcengine_video_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "id": "volc-1",
                "status": status,
                "content": { "video_url": "https://cdn.example/volc.mp4" },
            }))
            .expect("volcengine video query fixture"),
        );
    }

    fn script_suno(gateway: &ScriptedGateway, status: &'static str, _task: &'static str) {
        *gateway.suno_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "task_id": "suno-1",
                "status": status,
                "tracks": [{ "audio_url": "https://cdn.example/suno.mp3", "duration": 30.0 }],
            }))
            .expect("suno query fixture"),
        );
    }

    fn script_mureka(gateway: &ScriptedGateway, status: &'static str, _task: &'static str) {
        *gateway.mureka_retrieve_task.lock().unwrap() = Some(
            serde_json::from_value(serde_json::json!({
                "id": "mureka-1",
                "status": status,
                "audio_url": "https://cdn.example/mureka.mp3",
                "duration": 42,
            }))
            .expect("mureka query fixture"),
        );
    }

    let cases: Vec<QueryCase> = vec![
        QueryCase {
            label: "kling image",
            modality: GenerationModality::Image,
            operation_type: "text_to_image",
            vendor: "kling",
            task_id: "task-1",
            provider: |gateway| Box::new(ImageGenerationProviderAdapter::new(gateway, "openai")),
            script: script_kling_image,
        },
        QueryCase {
            label: "vidu image",
            modality: GenerationModality::Image,
            operation_type: "text_to_image",
            vendor: "vidu",
            task_id: "task-1",
            provider: |gateway| Box::new(ImageGenerationProviderAdapter::new(gateway, "openai")),
            script: script_vidu_image,
        },
        QueryCase {
            label: "openai video",
            modality: GenerationModality::Video,
            operation_type: "text_to_video",
            vendor: "openai",
            task_id: "video-1",
            provider: |gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai")),
            script: script_openai_video,
        },
        QueryCase {
            label: "kling video",
            modality: GenerationModality::Video,
            operation_type: "text_to_video",
            vendor: "kling",
            task_id: "task-1",
            provider: |gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai")),
            script: script_kling_video,
        },
        QueryCase {
            label: "vidu video",
            modality: GenerationModality::Video,
            operation_type: "text_to_video",
            vendor: "vidu",
            task_id: "task-1",
            provider: |gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai")),
            script: script_vidu_video,
        },
        QueryCase {
            label: "volcengine video",
            modality: GenerationModality::Video,
            operation_type: "text_to_video",
            vendor: "volcengine",
            task_id: "volc-1",
            provider: |gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai")),
            script: script_volcengine_video,
        },
        QueryCase {
            label: "suno music",
            modality: GenerationModality::Music,
            operation_type: "text_to_music",
            vendor: "suno",
            task_id: "suno-1",
            provider: |gateway| Box::new(MusicGenerationProviderAdapter::new(gateway, "suno")),
            script: script_suno,
        },
        QueryCase {
            label: "mureka music",
            modality: GenerationModality::Music,
            operation_type: "text_to_music",
            vendor: "mureka",
            task_id: "mureka-1",
            provider: |gateway| Box::new(MusicGenerationProviderAdapter::new(gateway, "suno")),
            script: script_mureka,
        },
    ];

    for case in cases {
        // In progress: the record stays running with the same vendor task id.
        let gateway = Arc::new(ScriptedGateway::default());
        (case.script)(&gateway, "processing", case.task_id);
        let provider = (case.provider)(Arc::clone(&gateway));
        let subject = pending_record(
            &record(case.modality, case.operation_type),
            case.vendor,
            case.task_id,
        );
        let outcome = runtime()
            .block_on(provider.retrieve(&subject, &context()))
            .unwrap_or_else(|error| panic!("{}: pending query failed: {error}", case.label))
            .unwrap_or_else(|| {
                panic!(
                    "{}: an async record with a task id must be polled, not ignored",
                    case.label
                )
            });
        assert!(
            matches!(
                outcome.record.status,
                GenerationStatus::Running | GenerationStatus::Queued
            ),
            "{}: an in-progress vendor status must stay non-terminal, got {:?}",
            case.label,
            outcome.record.status
        );
        assert_eq!(
            outcome.record.source_job_id.as_deref(),
            Some(case.task_id),
            "{}: a pending poll must keep the vendor task id",
            case.label
        );

        // Succeeded: media results are persisted for every vendor.
        let gateway = Arc::new(ScriptedGateway::default());
        (case.script)(&gateway, "succeeded", case.task_id);
        let provider = (case.provider)(Arc::clone(&gateway));
        let outcome = runtime()
            .block_on(provider.retrieve(&subject, &context()))
            .unwrap_or_else(|error| panic!("{}: succeeded query failed: {error}", case.label))
            .unwrap_or_else(|| panic!("{}: succeeded query must produce an outcome", case.label));
        assert_eq!(
            outcome.record.status,
            GenerationStatus::Succeeded,
            "{}: a vendor success must settle the record",
            case.label
        );
        assert!(
            !outcome.results.is_empty(),
            "{}: a vendor success must persist its returned media",
            case.label
        );

        // Failed: the record fails and the timeline names the failure.
        let gateway = Arc::new(ScriptedGateway::default());
        (case.script)(&gateway, "failed", case.task_id);
        let provider = (case.provider)(Arc::clone(&gateway));
        let outcome = runtime()
            .block_on(provider.retrieve(&subject, &context()))
            .unwrap_or_else(|error| panic!("{}: failed query failed: {error}", case.label))
            .unwrap_or_else(|| panic!("{}: failed query must produce an outcome", case.label));
        assert_eq!(
            outcome.record.status,
            GenerationStatus::Failed,
            "{}: a vendor failure must settle as failed",
            case.label
        );
        assert!(
            outcome.record.result_count == 0 && outcome.results.is_empty(),
            "{}: a failed task must not carry results",
            case.label
        );

        // Canceled: a vendor cancellation is its own terminal state.
        let gateway = Arc::new(ScriptedGateway::default());
        (case.script)(&gateway, "canceled", case.task_id);
        let provider = (case.provider)(Arc::clone(&gateway));
        let outcome = runtime()
            .block_on(provider.retrieve(&subject, &context()))
            .unwrap_or_else(|error| panic!("{}: canceled query failed: {error}", case.label))
            .unwrap_or_else(|| panic!("{}: canceled query must produce an outcome", case.label));
        assert_eq!(
            outcome.record.status,
            GenerationStatus::Canceled,
            "{}: a vendor cancellation must settle as canceled",
            case.label
        );
    }
}

/// A terminal success that carries no media is a failure, never an empty
/// success: reporting `succeeded` with zero results would make the product
/// render nothing while billing and the UI claim a delivered generation.
#[test]
fn a_terminal_success_without_media_fails_for_every_async_vendor() {
    let cases: Vec<(
        &'static str,
        Box<dyn Fn(Arc<ScriptedGateway>) -> Box<dyn GenerationProvider>>,
        GenerationModality,
        &'static str,
        &'static str,
        &'static str,
        fn(&ScriptedGateway),
    )> = vec![
        (
            "kling image",
            Box::new(|gateway| Box::new(ImageGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Image,
            "text_to_image",
            "kling",
            "task-1",
            |gateway| {
                *gateway.kling_image_retrieve_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({
                        "task_id": "task-1",
                        "status": "succeed",
                    }))
                    .expect("kling image query fixture"),
                );
            },
        ),
        (
            "vidu image",
            Box::new(|gateway| Box::new(ImageGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Image,
            "text_to_image",
            "vidu",
            "task-1",
            |gateway| {
                *gateway.vidu_image_creations.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({
                        "state": "success",
                        "creations": [],
                    }))
                    .expect("vidu image query fixture"),
                );
            },
        ),
        (
            "kling video",
            Box::new(|gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Video,
            "text_to_video",
            "kling",
            "task-1",
            |gateway| {
                *gateway.kling_video_retrieve_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({
                        "task_id": "task-1",
                        "status": "succeed",
                    }))
                    .expect("kling video query fixture"),
                );
            },
        ),
        (
            "vidu video",
            Box::new(|gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Video,
            "text_to_video",
            "vidu",
            "task-1",
            |gateway| {
                *gateway.vidu_video_creations.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({
                        "state": "success",
                        "creations": [],
                    }))
                    .expect("vidu video query fixture"),
                );
            },
        ),
        (
            "volcengine video",
            Box::new(|gateway| Box::new(VideoGenerationProviderAdapter::new(gateway, "openai"))),
            GenerationModality::Video,
            "text_to_video",
            "volcengine",
            "volc-1",
            |gateway| {
                *gateway.volcengine_video_retrieve_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({
                        "id": "volc-1",
                        "status": "succeeded",
                    }))
                    .expect("volcengine video query fixture"),
                );
            },
        ),
        (
            "suno music",
            Box::new(|gateway| Box::new(MusicGenerationProviderAdapter::new(gateway, "suno"))),
            GenerationModality::Music,
            "text_to_music",
            "suno",
            "suno-1",
            |gateway| {
                *gateway.suno_retrieve_task.lock().unwrap() = Some(
                    serde_json::from_value(serde_json::json!({
                        "task_id": "suno-1",
                        "status": "complete",
                        "tracks": [],
                    }))
                    .expect("suno query fixture"),
                );
            },
        ),
    ];

    for (label, build, modality, operation_type, vendor, task_id, script) in cases {
        let gateway = Arc::new(ScriptedGateway::default());
        script(&gateway);
        let provider = build(Arc::clone(&gateway));
        let subject = pending_record(&record(modality, operation_type), vendor, task_id);
        let outcome = runtime()
            .block_on(provider.retrieve(&subject, &context()))
            .unwrap_or_else(|error| panic!("{label}: query failed: {error}"))
            .unwrap_or_else(|| panic!("{label}: query must produce an outcome"));
        assert_eq!(
            outcome.record.status,
            GenerationStatus::Failed,
            "{label}: a terminal success without media must fail instead of reporting an empty success"
        );
        assert!(
            outcome.results.is_empty(),
            "{label}: the failed outcome must not fabricate results"
        );
    }
}
