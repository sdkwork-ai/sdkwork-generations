//! Coverage matrix for the vendor surfaces added after the first adapter set.
//!
//! Each vendor has its own create response shape and its own query surface.
//! These tests drive the real adapter code through the scripted gateway and pin:
//!
//! - synchronous vendors settle in dispatch with media;
//! - asynchronous vendors persist the vendor task id, poll the right surface and
//!   settle with returned media;
//! - a terminal success without media fails instead of reporting empty success;
//! - Alibaba/ByteDance speech and Stability music produce usable audio results.

use std::collections::HashMap;
use std::sync::Arc;

use cloudrouter_open_sdk::models::{
    AlibabaAsyncTask, AlibabaImageGenerationResponse, AlibabaVideoGenerationResponse,
    AlibabaVideoGenerationTask, ArkImageGenerationData, ArkVideoTaskContent,
    BlackForestLabsImageGenerationTask, BlackForestLabsVideoGenerationTask,
    BytedanceImageGenerationResponse, BytedanceVideoGenerationTask, LumaGenerationAssets,
    LumaVideoGenerationTask, MinimaxFileRetrieveResponse, MinimaxVideoGenerationTask,
    PixverseTaskResp, PixverseVideoGenerationResponse, PixverseVideoGenerationTask,
    ProviderGeneratedMedia, RunwayTask, RunwayTaskAccepted, StabilityImageGenerationResponse,
    XaiGeneratedImage, XaiImageGenerationResponse, XaiVideoGenerationTask, XaiVideoStartResponse,
    XaiVideoUrl, ZhipuImageGenerationResponse, ZhipuImageResult, ZhipuVideoGenerationTask,
    ZhipuVideoResult,
};
use sdkwork_generations_provider_adapter::gateway::test_support::ScriptedGateway;
use sdkwork_generations_provider_adapter::{
    ImageGenerationProviderAdapter, MusicGenerationProviderAdapter, VideoGenerationProviderAdapter,
    VoiceGenerationProviderAdapter,
};
use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
use sdkwork_intelligence_generations_service::domain::models::{
    CreateGenerationCommandRequest, GenerationModality, GenerationRecord, GenerationStatus,
};
use sdkwork_intelligence_generations_service::ports::GenerationProvider;

fn record(modality: GenerationModality, operation_type: &str) -> GenerationRecord {
    GenerationRecord {
        conversation_id: None,
        id: "gen-coverage".to_string(),
        tenant_id: "tenant-1".to_string(),
        organization_id: None,
        user_id: "user-1".to_string(),
        modality,
        operation_type: operation_type.to_string(),
        source_provider: None,
        source_job_id: None,
        prompt_preview: Some("coverage matrix".to_string()),
        status: GenerationStatus::Queued,
        favorite: false,
        result_count: 0,
        created_at: "2026-01-01T00:00:00Z".to_string(),
        updated_at: "2026-01-01T00:00:00Z".to_string(),
    }
}

fn command(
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
        prompt: "a coverage probe".to_string(),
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

fn result_urls(
    outcome: &sdkwork_intelligence_generations_service::ports::GenerationDispatchOutcome,
) -> Vec<String> {
    outcome
        .results
        .iter()
        .filter_map(|result| {
            result
                .resource_snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.url.clone())
        })
        .collect()
}

#[test]
fn new_synchronous_image_vendors_settle_with_media() {
    let runtime = runtime();

    // Stability AI: base64 JSON envelope becomes a data URI.
    let gateway = Arc::new(ScriptedGateway::default());
    *gateway.stability_image_response.lock().unwrap() = Some(StabilityImageGenerationResponse {
        finish_reason: Some("SUCCESS".to_string()),
        image: Some("aGVsbG8=".to_string()),
        seed: Some(7),
    });
    let adapter = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
    let outcome = runtime
        .block_on(adapter.dispatch(
            &record(GenerationModality::Image, "text_to_image"),
            &command("stability_ai", "stable-image-ultra", serde_json::json!({})),
            &context(),
        ))
        .expect("stability image dispatch");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert!(result_urls(&outcome)[0].starts_with("data:image/png;base64,"));
    let (mode, _request) = gateway
        .last_stability_image_request
        .lock()
        .unwrap()
        .clone()
        .expect("stability image request captured");
    assert_eq!(mode, "core");

    // xAI: URL response settles directly.
    let gateway = Arc::new(ScriptedGateway::default());
    *gateway.xai_image_response.lock().unwrap() = Some(XaiImageGenerationResponse {
        data: vec![XaiGeneratedImage {
            url: Some("https://cdn.example.test/xai.png".to_string()),
            ..Default::default()
        }],
        usage: None,
    });
    let adapter = ImageGenerationProviderAdapter::new(gateway, "openai");
    let outcome = runtime
        .block_on(adapter.dispatch(
            &record(GenerationModality::Image, "text_to_image"),
            &command("xai", "grok-2-image", serde_json::json!({})),
            &context(),
        ))
        .expect("xai image dispatch");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(
        result_urls(&outcome),
        vec!["https://cdn.example.test/xai.png"]
    );

    // Zhipu: URL response settles directly.
    let gateway = Arc::new(ScriptedGateway::default());
    *gateway.zhipu_image_response.lock().unwrap() = Some(ZhipuImageGenerationResponse {
        data: Some(vec![ZhipuImageResult {
            url: "https://cdn.example.test/zhipu.png".to_string(),
        }]),
        ..Default::default()
    });
    let adapter = ImageGenerationProviderAdapter::new(gateway, "openai");
    let outcome = runtime
        .block_on(adapter.dispatch(
            &record(GenerationModality::Image, "text_to_image"),
            &command("zhipu", "cogview-4", serde_json::json!({})),
            &context(),
        ))
        .expect("zhipu image dispatch");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(
        result_urls(&outcome),
        vec!["https://cdn.example.test/zhipu.png"]
    );
}

#[test]
fn new_async_image_vendors_persist_and_retrieve_media() {
    let runtime = runtime();

    // Alibaba: wrapped task envelope, then task query.
    let gateway = Arc::new(ScriptedGateway::default());
    *gateway.alibaba_image_response.lock().unwrap() = Some(AlibabaImageGenerationResponse {
        output: Some(AlibabaAsyncTask {
            task_id: Some("ali_img_1".to_string()),
            task_status: Some("PENDING".to_string()),
            ..Default::default()
        }),
        ..Default::default()
    });
    let adapter = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
    let subject = record(GenerationModality::Image, "text_to_image");
    let created = runtime
        .block_on(adapter.dispatch(
            &subject,
            &command("alibaba", "wan2.5-t2i-preview", serde_json::json!({})),
            &context(),
        ))
        .expect("alibaba image dispatch");
    assert_eq!(created.record.status, GenerationStatus::Running);
    assert_eq!(created.record.source_job_id.as_deref(), Some("ali_img_1"));
    assert_eq!(created.record.source_provider.as_deref(), Some("alibaba"));
    *gateway.alibaba_task.lock().unwrap() = Some(AlibabaVideoGenerationTask {
        output: Some(AlibabaAsyncTask {
            task_id: Some("ali_img_1".to_string()),
            task_status: Some("SUCCEEDED".to_string()),
            results: Some(vec![ProviderGeneratedMedia {
                url: Some("https://cdn.example.test/ali.png".to_string()),
                ..Default::default()
            }]),
            ..Default::default()
        }),
        ..Default::default()
    });
    let settled = runtime
        .block_on(adapter.retrieve(
            &pending_record(&subject, "alibaba", "ali_img_1"),
            &context(),
        ))
        .expect("alibaba image retrieve")
        .expect("outcome");
    assert_eq!(settled.record.status, GenerationStatus::Succeeded);
    assert_eq!(
        result_urls(&settled),
        vec!["https://cdn.example.test/ali.png"]
    );

    // A terminal success without media fails.
    *gateway.alibaba_task.lock().unwrap() = Some(AlibabaVideoGenerationTask {
        output: Some(AlibabaAsyncTask {
            task_id: Some("ali_img_1".to_string()),
            task_status: Some("SUCCEEDED".to_string()),
            ..Default::default()
        }),
        ..Default::default()
    });
    let empty = runtime
        .block_on(adapter.retrieve(
            &pending_record(&subject, "alibaba", "ali_img_1"),
            &context(),
        ))
        .expect("retrieve")
        .expect("outcome");
    assert_eq!(empty.record.status, GenerationStatus::Failed);

    // Black Forest Labs: Ready maps to succeeded and `sample` carries the URL.
    let gateway = Arc::new(ScriptedGateway::default());
    *gateway.black_forest_labs_image_task.lock().unwrap() =
        Some(BlackForestLabsImageGenerationTask {
            id: Some("bfl_img_1".to_string()),
            status: Some("Pending".to_string()),
            ..Default::default()
        });
    let adapter = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
    let created = runtime
        .block_on(adapter.dispatch(
            &subject,
            &command("black_forest_labs", "flux-2-pro", serde_json::json!({})),
            &context(),
        ))
        .expect("bfl image dispatch");
    assert_eq!(created.record.status, GenerationStatus::Running);
    assert_eq!(created.record.source_job_id.as_deref(), Some("bfl_img_1"));
    *gateway.black_forest_labs_image_task.lock().unwrap() =
        Some(BlackForestLabsImageGenerationTask {
            id: Some("bfl_img_1".to_string()),
            status: Some("Ready".to_string()),
            result: Some(HashMap::from([(
                "sample".to_string(),
                "https://cdn.example.test/bfl.png".to_string(),
            )])),
            ..Default::default()
        });
    let settled = runtime
        .block_on(adapter.retrieve(
            &pending_record(&subject, "black_forest_labs", "bfl_img_1"),
            &context(),
        ))
        .expect("bfl retrieve")
        .expect("outcome");
    assert_eq!(settled.record.status, GenerationStatus::Succeeded);
    assert_eq!(
        result_urls(&settled),
        vec!["https://cdn.example.test/bfl.png"]
    );
    // BFL Error maps to failed.
    *gateway.black_forest_labs_image_task.lock().unwrap() =
        Some(BlackForestLabsImageGenerationTask {
            id: Some("bfl_img_1".to_string()),
            status: Some("Error".to_string()),
            details: Some(HashMap::from([(
                "moderation".to_string(),
                "blocked".to_string(),
            )])),
            ..Default::default()
        });
    let failed = runtime
        .block_on(adapter.retrieve(
            &pending_record(&subject, "black_forest_labs", "bfl_img_1"),
            &context(),
        ))
        .expect("retrieve")
        .expect("outcome");
    assert_eq!(failed.record.status, GenerationStatus::Failed);

    // Runway: accepted task id, then SUCCEEDED output list.
    let gateway = Arc::new(ScriptedGateway::default());
    *gateway.runway_task_accepted.lock().unwrap() = Some(RunwayTaskAccepted {
        id: "runway_img_1".to_string(),
        estimated_cost: None,
    });
    let adapter = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
    let created = runtime
        .block_on(adapter.dispatch(
            &subject,
            &command("runway", "gen4_image", serde_json::json!({})),
            &context(),
        ))
        .expect("runway image dispatch");
    assert_eq!(created.record.status, GenerationStatus::Running);
    assert_eq!(
        created.record.source_job_id.as_deref(),
        Some("runway_img_1")
    );
    *gateway.runway_task.lock().unwrap() = Some(RunwayTask {
        id: Some("runway_img_1".to_string()),
        status: Some("SUCCEEDED".to_string()),
        output: Some(vec!["https://cdn.example.test/runway.png".to_string()]),
        ..Default::default()
    });
    let settled = runtime
        .block_on(adapter.retrieve(
            &pending_record(&subject, "runway", "runway_img_1"),
            &context(),
        ))
        .expect("runway retrieve")
        .expect("outcome");
    assert_eq!(settled.record.status, GenerationStatus::Succeeded);
    assert_eq!(
        result_urls(&settled),
        vec!["https://cdn.example.test/runway.png"]
    );
}

#[test]
fn new_async_video_vendors_persist_and_retrieve_media() {
    type CreateScript = fn(&ScriptedGateway, &str);
    type RetrieveScript = fn(&ScriptedGateway, &str);
    let runtime = runtime();

    let cases: Vec<(&str, &str, CreateScript, RetrieveScript, &str)> = vec![
        (
            "alibaba",
            "ali_vid_1",
            |gateway, _task_id| {
                *gateway.alibaba_video_response.lock().unwrap() =
                    Some(AlibabaVideoGenerationResponse {
                        output: Some(AlibabaAsyncTask {
                            task_id: Some("ali_vid_1".to_string()),
                            task_status: Some("PENDING".to_string()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    });
            },
            |gateway, _task_id| {
                *gateway.alibaba_task.lock().unwrap() = Some(AlibabaVideoGenerationTask {
                    output: Some(AlibabaAsyncTask {
                        task_id: Some("ali_vid_1".to_string()),
                        task_status: Some("SUCCEEDED".to_string()),
                        video_url: Some("https://cdn.example.test/ali.mp4".to_string()),
                        ..Default::default()
                    }),
                    ..Default::default()
                });
            },
            "https://cdn.example.test/ali.mp4",
        ),
        (
            "black_forest_labs",
            "bfl_vid_1",
            |gateway, _task_id| {
                *gateway.black_forest_labs_video_task.lock().unwrap() =
                    Some(BlackForestLabsVideoGenerationTask {
                        id: Some("bfl_vid_1".to_string()),
                        status: Some("Pending".to_string()),
                        ..Default::default()
                    });
            },
            |gateway, _task_id| {
                // BFL's shared `/get_result` is generated as the image task
                // type; its flat fields are identical for a video result.
                *gateway.black_forest_labs_image_task.lock().unwrap() =
                    Some(BlackForestLabsImageGenerationTask {
                        id: Some("bfl_vid_1".to_string()),
                        status: Some("Ready".to_string()),
                        result: Some(HashMap::from([(
                            "video".to_string(),
                            "https://cdn.example.test/bfl.mp4".to_string(),
                        )])),
                        ..Default::default()
                    });
            },
            "https://cdn.example.test/bfl.mp4",
        ),
        (
            "luma_ai",
            "luma_vid_1",
            |gateway, _task_id| {
                *gateway.luma_task.lock().unwrap() = Some(LumaVideoGenerationTask {
                    id: Some("luma_vid_1".to_string()),
                    state: Some("queued".to_string()),
                    ..Default::default()
                });
            },
            |gateway, _task_id| {
                *gateway.luma_task.lock().unwrap() = Some(LumaVideoGenerationTask {
                    id: Some("luma_vid_1".to_string()),
                    state: Some("completed".to_string()),
                    assets: Some(LumaGenerationAssets {
                        video: Some("https://cdn.example.test/luma.mp4".to_string()),
                        ..Default::default()
                    }),
                    ..Default::default()
                });
            },
            "https://cdn.example.test/luma.mp4",
        ),
        (
            "minimax",
            "mm_vid_1",
            |gateway, _task_id| {
                *gateway.minimax_video_task.lock().unwrap() = Some(MinimaxVideoGenerationTask {
                    task_id: Some("mm_vid_1".to_string()),
                    status: Some("Queueing".to_string()),
                    ..Default::default()
                });
            },
            |gateway, _task_id| {
                *gateway.minimax_video_task.lock().unwrap() = Some(MinimaxVideoGenerationTask {
                    task_id: Some("mm_vid_1".to_string()),
                    status: Some("Success".to_string()),
                    file_id: Some("mm_file_1".to_string()),
                    ..Default::default()
                });
                *gateway.minimax_file.lock().unwrap() = Some(MinimaxFileRetrieveResponse {
                    file: Some(HashMap::from([(
                        "download_url".to_string(),
                        "https://cdn.example.test/minimax.mp4".to_string(),
                    )])),
                    ..Default::default()
                });
            },
            "https://cdn.example.test/minimax.mp4",
        ),
        (
            "pixverse",
            "42",
            |gateway, _task_id| {
                *gateway.pixverse_response.lock().unwrap() =
                    Some(PixverseVideoGenerationResponse {
                        err_code: Some(0),
                        resp: Some(PixverseTaskResp {
                            video_id: Some(42),
                            status: Some(5),
                            ..Default::default()
                        }),
                        ..Default::default()
                    });
            },
            |gateway, _task_id| {
                *gateway.pixverse_task.lock().unwrap() = Some(PixverseVideoGenerationTask {
                    err_code: Some(0),
                    resp: Some(PixverseTaskResp {
                        video_id: Some(42),
                        status: Some(1),
                        url: Some("https://cdn.example.test/pixverse.mp4".to_string()),
                        ..Default::default()
                    }),
                    ..Default::default()
                });
            },
            "https://cdn.example.test/pixverse.mp4",
        ),
        (
            "runway",
            "runway_vid_1",
            |gateway, _task_id| {
                *gateway.runway_task_accepted.lock().unwrap() = Some(RunwayTaskAccepted {
                    id: "runway_vid_1".to_string(),
                    estimated_cost: None,
                });
            },
            |gateway, _task_id| {
                *gateway.runway_task.lock().unwrap() = Some(RunwayTask {
                    id: Some("runway_vid_1".to_string()),
                    status: Some("SUCCEEDED".to_string()),
                    output: Some(vec!["https://cdn.example.test/runway.mp4".to_string()]),
                    ..Default::default()
                });
            },
            "https://cdn.example.test/runway.mp4",
        ),
        (
            "xai",
            "xai_vid_1",
            |gateway, _task_id| {
                *gateway.xai_video_start.lock().unwrap() = Some(XaiVideoStartResponse {
                    request_id: "xai_vid_1".to_string(),
                });
            },
            |gateway, _task_id| {
                *gateway.xai_video_task.lock().unwrap() = Some(XaiVideoGenerationTask {
                    request_id: Some("xai_vid_1".to_string()),
                    status: "done".to_string(),
                    video: Some(XaiVideoUrl {
                        url: Some("https://cdn.example.test/xai.mp4".to_string()),
                        ..Default::default()
                    }),
                    ..Default::default()
                });
            },
            "https://cdn.example.test/xai.mp4",
        ),
        (
            "zhipu",
            "zhipu_vid_1",
            |gateway, _task_id| {
                *gateway.zhipu_video_task.lock().unwrap() = Some(ZhipuVideoGenerationTask {
                    id: Some("zhipu_vid_1".to_string()),
                    task_status: Some("PROCESSING".to_string()),
                    ..Default::default()
                });
            },
            |gateway, _task_id| {
                *gateway.zhipu_video_task.lock().unwrap() = Some(ZhipuVideoGenerationTask {
                    id: Some("zhipu_vid_1".to_string()),
                    task_status: Some("SUCCESS".to_string()),
                    video_result: Some(vec![ZhipuVideoResult {
                        url: Some("https://cdn.example.test/zhipu.mp4".to_string()),
                        ..Default::default()
                    }]),
                    ..Default::default()
                });
            },
            "https://cdn.example.test/zhipu.mp4",
        ),
    ];

    for (vendor, task_id, script_create, script_retrieve, expected_url) in cases {
        let gateway = Arc::new(ScriptedGateway::default());
        script_create(&gateway, task_id);
        let adapter = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");
        let subject = record(GenerationModality::Video, "text_to_video");
        let created = runtime
            .block_on(adapter.dispatch(
                &subject,
                &command(vendor, "catalog-video-model", serde_json::json!({})),
                &context(),
            ))
            .unwrap_or_else(|error| panic!("{vendor} video dispatch: {error}"));
        assert_eq!(created.record.status, GenerationStatus::Running, "{vendor}");
        assert_eq!(
            created.record.source_job_id.as_deref(),
            Some(task_id),
            "{vendor}"
        );
        assert_eq!(
            created.record.source_provider.as_deref(),
            Some(vendor),
            "{vendor}"
        );

        script_retrieve(&gateway, task_id);
        let settled = runtime
            .block_on(adapter.retrieve(&pending_record(&subject, vendor, task_id), &context()))
            .unwrap_or_else(|error| panic!("{vendor} video retrieve: {error}"))
            .unwrap_or_else(|| panic!("{vendor} video retrieve returned no outcome"));
        assert_eq!(
            settled.record.status,
            GenerationStatus::Succeeded,
            "{vendor}"
        );
        assert_eq!(
            result_urls(&settled),
            vec![expected_url.to_string()],
            "{vendor}"
        );
    }
}

#[test]
fn stability_music_alibaba_and_bytedance_speech_settle_with_audio() {
    let runtime = runtime();

    // Stability AI music.
    let gateway = Arc::new(ScriptedGateway::default());
    *gateway.stability_audio_bytes.lock().unwrap() = Some(vec![1u8, 2, 3, 4]);
    let adapter = MusicGenerationProviderAdapter::new(gateway.clone(), "suno");
    let outcome = runtime
        .block_on(adapter.dispatch(
            &record(GenerationModality::Music, "text_to_music"),
            &command(
                "stability_ai",
                "stable-audio-2.5-sfx",
                serde_json::json!({"durationSeconds": 12.0, "responseFormat": "wav"}),
            ),
            &context(),
        ))
        .expect("stability music dispatch");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert!(result_urls(&outcome)[0].starts_with("data:audio/wav;base64,"));
    let request = gateway
        .last_stability_audio_request
        .lock()
        .unwrap()
        .clone()
        .expect("stability audio request captured");
    assert_eq!(request.model.as_deref(), Some("stable-audio-2.5"));
    assert_eq!(request.output_format.as_deref(), Some("wav"));

    // Alibaba speech: nested `output.audio.url`.
    let gateway = Arc::new(ScriptedGateway::default());
    *gateway.alibaba_speech_response.lock().unwrap() = Some(
        sdkwork_generations_provider_adapter::gateway::AlibabaSpeechEnvelope {
            output: Some(serde_json::json!({
                "audio": {"url": "https://cdn.example.test/alibaba.mp3"},
                "finish_reason": "stop"
            })),
            ..Default::default()
        },
    );
    let adapter = VoiceGenerationProviderAdapter::new(gateway.clone(), "openai");
    let outcome = runtime
        .block_on(adapter.dispatch(
            &record(GenerationModality::Voice, "speech"),
            &command(
                "alibaba",
                "qwen3-tts-flash",
                serde_json::json!({"voiceId": "Cherry"}),
            ),
            &context(),
        ))
        .expect("alibaba speech dispatch");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(
        result_urls(&outcome),
        vec!["https://cdn.example.test/alibaba.mp3"]
    );
    let request = gateway
        .last_alibaba_speech_request
        .lock()
        .unwrap()
        .clone()
        .expect("alibaba speech request captured");
    assert_eq!(request.input.voice, "Cherry");
    assert_eq!(request.model, "qwen3-tts-flash");

    // ByteDance speech: speaker and model are carried into req_params.
    let gateway = Arc::new(ScriptedGateway::default());
    *gateway.bytedance_speech_bytes.lock().unwrap() = Some(vec![9u8, 8, 7]);
    let adapter = VoiceGenerationProviderAdapter::new(gateway.clone(), "openai");
    let outcome = runtime
        .block_on(adapter.dispatch(
            &record(GenerationModality::Voice, "speech"),
            &command(
                "bytedance",
                "seed-tts-2.0",
                serde_json::json!({"voiceId": "zh_female_cancan_mars"}),
            ),
            &context(),
        ))
        .expect("bytedance speech dispatch");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert!(result_urls(&outcome)[0].starts_with("data:audio/mpeg;base64,"));
    let request = gateway
        .last_bytedance_speech_request
        .lock()
        .unwrap()
        .clone()
        .expect("bytedance speech request captured");
    assert_eq!(request.req_params.speaker, "zh_female_cancan_mars");
    assert_eq!(request.req_params.model.as_deref(), Some("seed-tts-2.0"));
    assert_eq!(request.req_params.text, "a coverage probe");
}

#[test]
fn bytedance_seedream_and_seedance_use_their_own_surfaces() {
    let runtime = runtime();

    // Seedream image: synchronous OpenAI-style data envelope on the ByteDance route.
    let gateway = Arc::new(ScriptedGateway::default());
    *gateway.bytedance_image_response.lock().unwrap() = Some(BytedanceImageGenerationResponse {
        data: Some(vec![ArkImageGenerationData {
            url: Some("https://cdn.example.test/seedream.png".to_string()),
            ..Default::default()
        }]),
        ..Default::default()
    });
    let adapter = ImageGenerationProviderAdapter::new(gateway.clone(), "openai");
    let outcome = runtime
        .block_on(adapter.dispatch(
            &record(GenerationModality::Image, "text_to_image"),
            &command(
                "bytedance",
                "doubao-seedream-4-0-250828",
                serde_json::json!({"generationConfig": {"size": "2048x2048"}}),
            ),
            &context(),
        ))
        .expect("bytedance image dispatch");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(
        result_urls(&outcome),
        vec!["https://cdn.example.test/seedream.png"]
    );
    assert_eq!(outcome.record.source_provider.as_deref(), Some("bytedance"));
    let request = gateway
        .last_bytedance_image_request
        .lock()
        .unwrap()
        .clone()
        .expect("bytedance image request captured");
    assert_eq!(request.model, "doubao-seedream-4-0-250828");
    assert_eq!(request.size.as_deref(), Some("2048x2048"));
    assert!(gateway
        .last_volcengine_image_request
        .lock()
        .unwrap()
        .is_none());

    // Seedance video: async task on the ByteDance route, then poll the same route.
    let gateway = Arc::new(ScriptedGateway::default());
    *gateway.bytedance_video_task.lock().unwrap() = Some(BytedanceVideoGenerationTask {
        id: Some("bytedance-task-1".to_string()),
        ..Default::default()
    });
    let adapter = VideoGenerationProviderAdapter::new(gateway.clone(), "openai");
    let pending_record_source = record(GenerationModality::Video, "text_to_video");
    let outcome = runtime
        .block_on(adapter.dispatch(
            &pending_record_source,
            &command(
                "bytedance",
                "doubao-seedance-2-0-260128",
                serde_json::json!({
                    "generationConfig": {"resolution": "720p", "durationSeconds": 5}
                }),
            ),
            &context(),
        ))
        .expect("bytedance video dispatch");
    assert_eq!(outcome.record.status, GenerationStatus::Running);
    assert_eq!(
        outcome.record.source_job_id.as_deref(),
        Some("bytedance-task-1")
    );
    assert_eq!(outcome.record.source_provider.as_deref(), Some("bytedance"));
    let body = gateway
        .last_bytedance_video_request
        .lock()
        .unwrap()
        .clone()
        .expect("bytedance video body captured");
    assert_eq!(body["model"], "doubao-seedance-2-0-260128");
    assert_eq!(body["content"][0]["type"], "text");
    assert!(gateway
        .last_volcengine_video_request
        .lock()
        .unwrap()
        .is_none());

    *gateway.bytedance_video_retrieve_task.lock().unwrap() = Some(BytedanceVideoGenerationTask {
        id: Some("bytedance-task-1".to_string()),
        status: Some("succeeded".to_string()),
        content: Some(ArkVideoTaskContent {
            video_url: Some("https://cdn.example.test/seedance.mp4".to_string()),
            ..Default::default()
        }),
        ..Default::default()
    });
    let pending = pending_record(&pending_record_source, "bytedance", "bytedance-task-1");
    let outcome = runtime
        .block_on(adapter.retrieve(&pending, &context()))
        .expect("bytedance retrieve")
        .expect("a retrieve outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(
        result_urls(&outcome),
        vec!["https://cdn.example.test/seedance.mp4"]
    );
    assert_eq!(
        gateway
            .last_bytedance_video_retrieve_task_id
            .lock()
            .unwrap()
            .as_deref(),
        Some("bytedance-task-1")
    );
}
