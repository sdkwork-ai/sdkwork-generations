//! Vendor HTTP contract tests for the seven Playground generation types.
//!
//! The crate's unit tests drive a scripted `MediaSdkGateway` and assert the
//! typed vendor requests. This suite closes the last gap: it runs the real
//! `CloudRouterMediaGateway` (generated CloudRouter SDK + HTTP transport)
//! against a local mock vendor server and asserts what actually crosses the
//! wire — the vendor path, the vendor request parameters, and that the vendor
//! response is parsed back into succeeded generation results.
//!
//! One case per creation type the Playground composer offers:
//!   image         → POST /v1/images/generations                 (OpenAI)
//!   video         → POST /kling/v1/videos/generations            (Kling)
//!   digital human → POST /kling/v1/videos/avatar                 (Kling avatar)
//!   motion        → POST /kling/v1/videos/motion-control         (Kling motion control)
//!   music         → POST /minimax/v1/music_generation            (MiniMax)
//!   voice         → POST /elevenlabs/v1/text-to-speech/{voice}   (ElevenLabs)
//!   sfx           → POST /elevenlabs/v1/sound-generation         (ElevenLabs)
//!
//! No network, no credentials: every request is answered by the in-process
//! mock server below.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use sdkwork_generations_provider_adapter::{
    CloudRouterMediaGateway, GatewaySettings, ImageGenerationProviderAdapter, MediaSdkGateway,
    MusicGenerationProviderAdapter, SoundEffectGenerationProviderAdapter,
    VideoGenerationProviderAdapter, VoiceGenerationProviderAdapter,
};
use sdkwork_intelligence_generations_service::context::GenerationsRequestContext;
use sdkwork_intelligence_generations_service::domain::models::{
    CreateGenerationCommandRequest, GenerationModality, GenerationRecord, GenerationStatus,
};
use sdkwork_intelligence_generations_service::ports::GenerationProvider;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// One HTTP request the mock vendor received, already split into wire parts.
#[derive(Debug, Clone)]
struct CapturedRequest {
    method: String,
    path: String,
    headers: String,
    body: serde_json::Value,
}

/// A local mock vendor that answers every request with `response_body`.
struct MockVendor {
    base_url: String,
    requests: Arc<Mutex<Vec<CapturedRequest>>>,
}

impl MockVendor {
    fn take(&self) -> CapturedRequest {
        let mut requests = self.requests.lock().expect("mock vendor requests");
        assert_eq!(
            requests.len(),
            1,
            "one creation type must make exactly one vendor call, got {} requests",
            requests.len()
        );
        requests.remove(0)
    }

    fn take_all(&self) -> Vec<CapturedRequest> {
        std::mem::take(&mut *self.requests.lock().expect("mock vendor requests"))
    }
}

/// Start a local HTTP mock vendor answering each accepted connection with
/// `response_body` as `application/json`.
async fn start_mock_vendor(response_body: &'static str) -> MockVendor {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind the mock vendor");
    let addr: SocketAddr = listener.local_addr().expect("mock vendor address");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&requests);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let sink = Arc::clone(&sink);
            tokio::spawn(async move {
                let Some(captured) = read_request(&mut socket).await else {
                    return;
                };
                sink.lock().expect("record the request").push(captured);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body,
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    MockVendor {
        base_url: format!("http://{addr}"),
        requests,
    }
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<CapturedRequest> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let content_length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    let body_start = header_end + 4;
    while buffer.len() < body_start + content_length {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body_bytes = &buffer[body_start..(body_start + content_length).min(buffer.len())];
    let body = if body_bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(body_bytes).expect("mock vendor received a JSON body")
    };
    let mut request_line = head.lines().next().unwrap_or_default().split_whitespace();
    Some(CapturedRequest {
        method: request_line.next().unwrap_or_default().to_string(),
        path: request_line.next().unwrap_or_default().to_string(),
        headers: head.to_ascii_lowercase(),
        body,
    })
}

fn record(modality: GenerationModality, operation_type: &str) -> GenerationRecord {
    GenerationRecord {
        conversation_id: None,
        id: "gen-http-1".to_string(),
        tenant_id: "tenant-1".to_string(),
        organization_id: None,
        user_id: "user-1".to_string(),
        modality,
        operation_type: operation_type.to_string(),
        source_provider: None,
        source_job_id: None,
        prompt_preview: Some("a vendor HTTP probe".to_string()),
        status: GenerationStatus::Queued,
        favorite: false,
        result_count: 0,
        created_at: "2026-01-01T00:00:00Z".to_string(),
        updated_at: "2026-01-01T00:00:00Z".to_string(),
    }
}

fn command(model: &str, parameters: serde_json::Value) -> CreateGenerationCommandRequest {
    CreateGenerationCommandRequest {
        tenant_id: "tenant-1".to_string(),
        organization_id: None,
        prompt: "a vendor HTTP probe".to_string(),
        model: Some(model.to_string()),
        input_asset_ids: None,
        parameters: Some(parameters),
        conversation_id: None,
    }
}

fn context() -> GenerationsRequestContext {
    GenerationsRequestContext::from_parts(
        "tenant-1".to_string(),
        "user-1".to_string(),
        "trace-1".to_string(),
    )
}

/// The gateway the production registry builds, pointed at `base_url`.
fn gateway(base_url: &str) -> Arc<dyn MediaSdkGateway> {
    Arc::new(
        CloudRouterMediaGateway::new(&GatewaySettings {
            base_url: base_url.to_string(),
            api_key: Some("mock-vendor-api-key".to_string()),
            auth_token: None,
            access_token: None,
        })
        .expect("the explicit media gateway override must build a client"),
    )
}

fn assert_service_identity(request: &CapturedRequest) {
    assert!(
        request.headers.contains("x-api-key: mock-vendor-api-key"),
        "a caller-less dispatch authenticates with the declared service API key, headers: {}",
        request.headers
    );
}

// ---------------------------------------------------------------------------
// image
// ---------------------------------------------------------------------------

#[tokio::test]
async fn image_generation_sends_the_vendor_image_request_and_parses_its_result() {
    let vendor = start_mock_vendor(
        r#"{"created":1,"data":[{"url":"https://cdn.example/vendor-image.png"}]}"#,
    )
    .await;
    let provider = ImageGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Image, "text_to_image"),
            &command(
                "openai/gpt-image-2",
                serde_json::json!({
                    "vendor": "openai",
                    "generationConfig": {
                        "aspectRatio": "16:9",
                        "resolution": "1K",
                        "imageCount": 2,
                        "size": "1344x768"
                    }
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the image call");

    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the vendor image url is parsed into a result");
    assert_eq!(
        snapshot.url.as_deref(),
        Some("https://cdn.example/vendor-image.png")
    );

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/v1/images/generations");
    assert_service_identity(&request);
    assert_eq!(
        request.body["model"], "gpt-image-2",
        "the vendor prefix is stripped"
    );
    assert_eq!(request.body["prompt"], "a vendor HTTP probe");
    assert_eq!(request.body["n"], 2, "imageCount is the vendor's n");
    assert_eq!(
        request.body["size"], "1344x768",
        "the explicit pixel size wins"
    );
}

// ---------------------------------------------------------------------------
// video
// ---------------------------------------------------------------------------

#[tokio::test]
async fn video_generation_sends_the_kling_video_request_and_parses_its_task() {
    let vendor = start_mock_vendor(
        r#"{"task_id":"kling-task-1","status":"succeeded","videos":[{"url":"https://cdn.example/vendor-video.mp4"}]}"#,
    )
    .await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Video, "text_to_video"),
            &command(
                "kling/kling-v3",
                serde_json::json!({
                    "vendor": "kling",
                    "generationConfig": {
                        "aspectRatio": "16:9",
                        "resolution": "720p",
                        "durationSeconds": 5,
                        "audio": true
                    }
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the video call");

    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(outcome.record.source_provider.as_deref(), Some("kling"));
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the vendor video url is parsed into a result");
    assert_eq!(
        snapshot.url.as_deref(),
        Some("https://cdn.example/vendor-video.mp4")
    );

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/kling/v1/videos/generations");
    assert_service_identity(&request);
    assert_eq!(request.body["model"], "kling-v3");
    assert_eq!(request.body["prompt"], "a vendor HTTP probe");
    assert_eq!(
        request.body["duration"], 5,
        "durationSeconds is the vendor's duration"
    );
}

// ---------------------------------------------------------------------------
// digital human (avatar)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn digital_human_sends_the_kling_avatar_request_and_parses_its_task() {
    let vendor = start_mock_vendor(
        r#"{"task_id":"kling-avatar-1","status":"succeeded","videos":[{"url":"https://cdn.example/vendor-avatar.mp4"}]}"#,
    )
    .await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Video, "avatar_video"),
            &command(
                "kling/kling-ai-avatar-v2",
                serde_json::json!({
                    "vendor": "kling",
                    "audioUrl": "https://cdn.example/driving.mp3",
                    "voice": "voice-1",
                    "referenceAssets": [
                        { "url": "https://cdn.example/character.png", "kind": "image", "role": "reference_image" },
                        { "url": "https://cdn.example/driving.mp3", "kind": "audio", "role": "reference_audio" }
                    ]
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the avatar call");

    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the vendor avatar video is parsed into a result");
    assert_eq!(
        snapshot.url.as_deref(),
        Some("https://cdn.example/vendor-avatar.mp4")
    );

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/kling/v1/videos/avatar");
    assert_service_identity(&request);
    assert_eq!(
        request.body["human_image"], "https://cdn.example/character.png",
        "the character reference image is the avatar's human_image"
    );
    assert_eq!(
        request.body["audio_url"], "https://cdn.example/driving.mp3",
        "the driving audio rides audio_url"
    );
    assert_eq!(request.body["model_name"], "kling-ai-avatar-v2");
    assert_eq!(request.body["voice_mode"], "audio");
}

// ---------------------------------------------------------------------------
// action / motion mimicry
// ---------------------------------------------------------------------------

#[tokio::test]
async fn motion_mimicry_sends_the_kling_motion_control_request_and_parses_its_task() {
    let vendor = start_mock_vendor(
        r#"{"task_id":"kling-motion-1","status":"succeeded","videos":[{"url":"https://cdn.example/vendor-motion.mp4"}]}"#,
    )
    .await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Video, "motion_mimicry"),
            &command(
                "kling/kling-v3",
                serde_json::json!({
                    "vendor": "kling",
                    "referenceAssets": [
                        { "url": "https://cdn.example/dancer.png", "kind": "image", "role": "first_frame" },
                        { "url": "https://cdn.example/dance.mp4", "kind": "video", "role": "reference_video" }
                    ]
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the motion-control call");

    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the vendor motion video is parsed into a result");
    assert_eq!(
        snapshot.url.as_deref(),
        Some("https://cdn.example/vendor-motion.mp4")
    );

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/kling/v1/videos/motion-control");
    assert_service_identity(&request);
    assert_eq!(request.body["image"], "https://cdn.example/dancer.png");
    assert_eq!(request.body["video"], "https://cdn.example/dance.mp4");
    assert_eq!(request.body["model_name"], "kling-v3");
}

// ---------------------------------------------------------------------------
// music
// ---------------------------------------------------------------------------

#[tokio::test]
async fn music_generation_sends_the_minimax_music_request_and_parses_its_audio() {
    let vendor = start_mock_vendor(
        r#"{"base_resp":{"status_code":0,"status_msg":"success"},"data":{"status":2,"audio":"https://cdn.example/vendor-song.wav","extra_info":{"music_duration":42.5}}}"#,
    )
    .await;
    let provider = MusicGenerationProviderAdapter::new(gateway(&vendor.base_url), "suno");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Music, "lyrics_to_music"),
            &command(
                "minimax/music-3.0",
                serde_json::json!({
                    "vendor": "minimax",
                    "lyrics": "[Verse]\nmoonlight",
                    "audioFormat": "wav",
                    "sampleRate": 44100,
                    "isInstrumental": false
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the music call");

    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(outcome.record.source_provider.as_deref(), Some("minimax"));
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the vendor audio url is parsed into a result");
    assert_eq!(
        snapshot.url.as_deref(),
        Some("https://cdn.example/vendor-song.wav")
    );
    assert_eq!(snapshot.content_type.as_deref(), Some("audio/wav"));

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/minimax/v1/music_generation");
    assert_service_identity(&request);
    assert_eq!(request.body["model"], "music-3.0");
    assert_eq!(request.body["lyrics"], "[Verse]\nmoonlight");
    assert_eq!(request.body["output_format"], "url");
    assert_eq!(request.body["audio_setting"]["sample_rate"], 44100);
}

// ---------------------------------------------------------------------------
// voice
// ---------------------------------------------------------------------------

#[tokio::test]
async fn voice_generation_sends_the_elevenlabs_tts_request_and_parses_its_audio() {
    let vendor = start_mock_vendor(
        r#"{"audio_url":"https://cdn.example/vendor-speech.mp3","id":"tts-1","status":"succeeded"}"#,
    )
    .await;
    let provider = VoiceGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Voice, "speech"),
            &command(
                "elevenlabs/eleven_flash_v2_5",
                serde_json::json!({
                    "vendor": "elevenlabs",
                    "voice": "21m00Tcm4TlvDq8ikWAM",
                    "stability": 0.4,
                    "similarity": 0.8
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the speech call");

    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the vendor speech url is parsed into a result");
    assert_eq!(
        snapshot.url.as_deref(),
        Some("https://cdn.example/vendor-speech.mp3")
    );
    assert_eq!(snapshot.content_type.as_deref(), Some("audio/mpeg"));

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert!(
        request
            .path
            .starts_with("/elevenlabs/v1/text-to-speech/21m00Tcm4TlvDq8ikWAM"),
        "the voice id is a path segment, got {}",
        request.path
    );
    assert_service_identity(&request);
    assert_eq!(request.body["text"], "a vendor HTTP probe");
    assert_eq!(request.body["model_id"], "eleven_flash_v2_5");
    assert_eq!(request.body["voice_settings"]["stability"], 0.4);
    assert_eq!(request.body["voice_settings"]["similarity_boost"], 0.8);
}

// ---------------------------------------------------------------------------
// sound effects
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sound_effect_generation_sends_the_elevenlabs_sound_request_and_parses_its_audio() {
    let vendor = start_mock_vendor(r#"{"audio_url":"https://cdn.example/vendor-sfx.mp3"}"#).await;
    let provider =
        SoundEffectGenerationProviderAdapter::new(gateway(&vendor.base_url), "elevenlabs");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Sfx, "sound_effects"),
            &command(
                "elevenlabs/eleven_text_to_sound_v2",
                serde_json::json!({
                    "vendor": "elevenlabs",
                    "generationConfig": {
                        "durationSeconds": 4,
                        "loop": true,
                        "promptInfluence": 0.6
                    }
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the sound-effect call");

    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the vendor sfx url is parsed into a result");
    assert_eq!(
        snapshot.url.as_deref(),
        Some("https://cdn.example/vendor-sfx.mp3")
    );
    assert_eq!(snapshot.content_type.as_deref(), Some("audio/mpeg"));

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert!(
        request.path.starts_with("/elevenlabs/v1/sound-generation"),
        "got {}",
        request.path
    );
    assert_service_identity(&request);
    assert_eq!(request.body["text"], "a vendor HTTP probe");
    assert_eq!(request.body["model_id"], "eleven_text_to_sound_v2");
    assert_eq!(request.body["duration_seconds"], 4.0);
    assert_eq!(request.body["loop"], true);
    assert_eq!(request.body["prompt_influence"], 0.6);
}

// ---------------------------------------------------------------------------
// Distributed login state: the caller's dual tokens cross the service hop
// ---------------------------------------------------------------------------

/// A caller-bound dispatch keeps the user's login state across the distributed
/// call: the verified `auth_token` and `access_token` (the dual-token pair
/// every SDKWork service resolves tenant / organization scope from) travel as
/// `Authorization: Bearer <auth_token>` + `Access-Token: <access_token>` to
/// the next service, replacing the declared service API key.
///
/// The client never projects tenant / organization identity onto the wire:
/// no `x-sdkwork-tenant-id` / `x-tenant-id` / `x-user-id` / `x-platform`
/// header is forged from the credentials. Scope stays server-resolved from
/// the verified token pair (TENANT → organization 0, ORGANIZATION → its own
/// organization).
#[tokio::test]
async fn caller_dual_tokens_reach_the_vendor_and_no_tenant_projection_header_is_forged() {
    let vendor =
        start_mock_vendor(r#"{"created":1,"data":[{"url":"https://cdn.example/dual-token.png"}]}"#)
            .await;
    let provider = ImageGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let caller = sdkwork_utils_rust::caller_identity::CallerCredentials::new(
        Some("caller-auth-token".to_string()),
        Some("caller-access-token".to_string()),
    );
    let caller_context = GenerationsRequestContext::from_parts(
        "tenant-1".to_string(),
        "user-1".to_string(),
        "trace-1".to_string(),
    )
    .with_caller(caller);

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Image, "text_to_image"),
            &command(
                "openai/gpt-image-2",
                serde_json::json!({ "vendor": "openai" }),
            ),
            &caller_context,
        )
        .await
        .expect("the mock vendor answered the caller-bound image call");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);

    let request = vendor.take();
    let headers = &request.headers;
    assert!(
        headers.contains("authorization: bearer caller-auth-token"),
        "the user's auth token must cross the service hop, headers: {headers}"
    );
    assert!(
        headers.contains("access-token: caller-access-token"),
        "the user's session access token must cross the service hop, headers: {headers}"
    );
    assert!(
        !headers.contains("x-api-key: mock-vendor-api-key"),
        "a caller-bound dispatch uses the caller's dual tokens, not the declared service key: {headers}"
    );
    for forbidden in [
        "x-sdkwork-tenant-id",
        "x-tenant-id",
        "x-user-id",
        "x-platform",
    ] {
        assert!(
            !headers.contains(forbidden),
            "identity must stay server-resolved from the verified tokens; {forbidden} must not be projected: {headers}"
        );
    }
}

// ---------------------------------------------------------------------------
// Kling image (the contract wraps the task record in a `data` envelope)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn kling_image_generation_unwraps_the_wrapped_task_envelope() {
    let vendor = start_mock_vendor(
        r#"{"code":0,"message":"","request_id":"req-1","data":{"task_id":"kling-image-task-1","task_status":"succeed","task_status_msg":"","task_result":{"images":[{"index":0,"url":"https://cdn.example/vendor-kling-image.png"}]}}}"#,
    )
    .await;
    let provider = ImageGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Image, "text_to_image"),
            &command(
                "kling/kling-image-3.0",
                serde_json::json!({
                    "vendor": "kling",
                    "generationConfig": { "aspectRatio": "1:1" }
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the Kling image call");

    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the wrapped Kling task images are parsed into a result");
    assert_eq!(
        snapshot.url.as_deref(),
        Some("https://cdn.example/vendor-kling-image.png")
    );

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/kling/v1/images/generations");
    assert_service_identity(&request);
    assert_eq!(request.body["model_name"], "kling-image-3.0");
    assert_eq!(request.body["prompt"], "a vendor HTTP probe");
    assert_eq!(request.body["aspect_ratio"], "1:1");
    assert!(
        request.body.get("image_reference_list").is_none(),
        "the vendor contract has no multi-reference field: {}",
        request.body
    );
}

#[tokio::test]
async fn kling_image_retrieve_reads_the_wrapped_query_envelope() {
    let vendor = start_mock_vendor(
        r#"{"code":0,"message":"","request_id":"req-2","data":{"task_id":"kling-image-task-1","task_status":"succeed","task_status_msg":"","task_result":{"images":[{"index":0,"url":"https://cdn.example/vendor-kling-image-2.png"}]}}}"#,
    )
    .await;
    let provider = ImageGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let mut record = record(GenerationModality::Image, "text_to_image");
    record.source_provider = Some("kling".to_string());
    record.source_job_id = Some("kling-image-task-1".to_string());

    let outcome = provider
        .retrieve(&record, &context())
        .await
        .expect("the mock vendor answered the Kling image query")
        .expect("the query produces an outcome");

    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the queried Kling task images are parsed into a result");
    assert_eq!(
        snapshot.url.as_deref(),
        Some("https://cdn.example/vendor-kling-image-2.png")
    );

    let request = vendor.take();
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/kling/v1/tasks/kling-image-task-1");
    assert_service_identity(&request);
}

#[tokio::test]
async fn caller_dual_tokens_reach_the_vendor_query_endpoint_on_retrieve() {
    let vendor = start_mock_vendor(
        r#"{"code":0,"message":"","request_id":"req-3","data":{"task_id":"kling-image-task-9","task_status":"succeed","task_status_msg":"","task_result":{"images":[{"index":0,"url":"https://cdn.example/vendor-kling-image-9.png"}]}}}"#,
    )
    .await;
    let provider = ImageGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let mut record = record(GenerationModality::Image, "text_to_image");
    record.source_provider = Some("kling".to_string());
    record.source_job_id = Some("kling-image-task-9".to_string());
    record.status = GenerationStatus::Running;
    let caller_context =
        context().with_caller(sdkwork_utils_rust::caller_identity::CallerCredentials::new(
            Some("caller-auth-token".to_string()),
            Some("caller-access-token".to_string()),
        ));

    let outcome = provider
        .retrieve(&record, &caller_context)
        .await
        .expect("the mock vendor answered the caller-bound query")
        .expect("the query produces an outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);

    let request = vendor.take();
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/kling/v1/tasks/kling-image-task-9");
    let headers = &request.headers;
    assert!(
        headers.contains("authorization: bearer caller-auth-token"),
        "polling must carry the caller's auth token, headers: {headers}"
    );
    assert!(
        headers.contains("access-token: caller-access-token"),
        "polling must carry the caller's access token, headers: {headers}"
    );
    assert!(
        !headers.contains("x-api-key: mock-vendor-api-key"),
        "a caller-bound query must not fall back to the service API key: {headers}"
    );
    for forbidden in [
        "x-sdkwork-tenant-id",
        "x-tenant-id",
        "x-user-id",
        "x-platform",
    ] {
        assert!(
            !headers.contains(forbidden),
            "polling must not project identity headers; {forbidden} appeared: {headers}"
        );
    }
}

#[tokio::test]
async fn caller_dual_tokens_reach_kling_video_query_on_retrieve() {
    let vendor = start_mock_vendor(
        r#"{"task_id":"kling-video-task-9","state":"succeed","videos":[{"url":"https://cdn.example/kling-video-9.mp4"}]}"#,
    )
    .await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let mut record = record(GenerationModality::Video, "text_to_video");
    record.source_provider = Some("kling".to_string());
    record.source_job_id = Some("kling-video-task-9".to_string());
    record.status = GenerationStatus::Running;
    let caller_context =
        context().with_caller(sdkwork_utils_rust::caller_identity::CallerCredentials::new(
            Some("caller-auth-token".to_string()),
            Some("caller-access-token".to_string()),
        ));

    let outcome = provider
        .retrieve(&record, &caller_context)
        .await
        .expect("the mock vendor answered the caller-bound video query")
        .expect("the query produces an outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);

    let request = vendor.take();
    assert_eq!(request.method, "GET");
    assert_eq!(
        request.path,
        "/kling/v1/videos/generations/kling-video-task-9"
    );
    let headers = &request.headers;
    assert!(headers.contains("authorization: bearer caller-auth-token"));
    assert!(headers.contains("access-token: caller-access-token"));
    assert!(!headers.contains("x-api-key: mock-vendor-api-key"));
}

// ---------------------------------------------------------------------------
// additional vendor surfaces (create request shapes)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runway_image_creation_sends_version_header_and_prompt_text() {
    let vendor = start_mock_vendor(r#"{"id":"runway-task-1"}"#).await;
    let provider = ImageGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Image, "text_to_image"),
            &command(
                "gen4_image",
                serde_json::json!({
                    "vendor": "runway",
                    "generationConfig": { "aspectRatio": "16:9", "seed": 7 }
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the runway image call");
    assert_eq!(outcome.record.status, GenerationStatus::Running);
    assert_eq!(
        outcome.record.source_job_id.as_deref(),
        Some("runway-task-1")
    );

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/runway/v1/text_to_image");
    assert_service_identity(&request);
    assert!(
        request.headers.contains("x-runway-version: 2024-11-06"),
        "runway requires the version header, headers: {}",
        request.headers
    );
    assert_eq!(request.body["promptText"], "a vendor HTTP probe");
    assert_eq!(request.body["model"], "gen4_image");
    assert_eq!(request.body["ratio"], "16:9");
    assert_eq!(request.body["seed"], 7);
}

#[tokio::test]
async fn pixverse_video_creation_sends_uuid_trace_header_and_maps_quality() {
    // The generated PixVerse envelope is PascalCase (`ErrCode` / `Resp`).
    let vendor = start_mock_vendor(r#"{"ErrCode":0,"Resp":{"video_id":4242,"status":5}}"#).await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Video, "text_to_video"),
            &command(
                "v4",
                serde_json::json!({
                    "vendor": "pixverse",
                    "generationConfig": {
                        "aspectRatio": "16:9",
                        "resolution": "720p",
                        "durationSeconds": 5
                    }
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the pixverse video call");
    assert_eq!(outcome.record.status, GenerationStatus::Running);
    assert_eq!(outcome.record.source_job_id.as_deref(), Some("4242"));

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/pixverse/openapi/v2/video/text/generate");
    assert_service_identity(&request);
    let trace_header = request
        .headers
        .lines()
        .find_map(|line| line.strip_prefix("ai-trace-id: "))
        .expect("pixverse requires the trace header");
    assert_eq!(
        uuid::Uuid::parse_str(trace_header.trim()).is_ok(),
        true,
        "the trace header must be a UUID, got {trace_header}"
    );
    assert_eq!(request.body["model"], "v4");
    assert_eq!(request.body["prompt"], "a vendor HTTP probe");
    assert_eq!(request.body["duration"], 5);
    assert_eq!(request.body["quality"], "720p");
    assert_eq!(request.body["aspect_ratio"], "16:9");
}

#[tokio::test]
async fn alibaba_image_creation_sends_async_header_and_wrapped_request() {
    let vendor = start_mock_vendor(
        r#"{"output":{"task_id":"ali-task-1","task_status":"PENDING"},"request_id":"req-1"}"#,
    )
    .await;
    let provider = ImageGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Image, "text_to_image"),
            &command(
                "wan2.5-t2i-preview",
                serde_json::json!({
                    "vendor": "alibaba",
                    "generationConfig": {
                        "size": "1024x1024",
                        "imageCount": 2,
                        "seed": 7
                    }
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the alibaba image call");
    assert_eq!(outcome.record.status, GenerationStatus::Running);
    assert_eq!(outcome.record.source_job_id.as_deref(), Some("ali-task-1"));

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(
        request.path,
        "/alibaba/api/v1/services/aigc/text2image/image-synthesis"
    );
    assert_service_identity(&request);
    assert!(
        request.headers.contains("x-dashscope-async: enable"),
        "DashScope requires the async header, headers: {}",
        request.headers
    );
    assert_eq!(request.body["model"], "wan2.5-t2i-preview");
    assert_eq!(request.body["input"]["prompt"], "a vendor HTTP probe");
    assert_eq!(request.body["parameters"]["size"], "1024*1024");
    assert_eq!(request.body["parameters"]["n"], "2");
    assert_eq!(request.body["parameters"]["seed"], "7");
}

#[tokio::test]
async fn black_forest_labs_image_creation_uses_the_flux_suffix_in_the_path() {
    let vendor = start_mock_vendor(r#"{"id":"bfl-task-1","status":"Pending"}"#).await;
    let provider = ImageGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Image, "text_to_image"),
            &command(
                "flux-2-pro",
                serde_json::json!({
                    "vendor": "black_forest_labs",
                    "generationConfig": { "aspectRatio": "16:9" }
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the black forest labs image call");
    assert_eq!(outcome.record.status, GenerationStatus::Running);
    assert_eq!(outcome.record.source_job_id.as_deref(), Some("bfl-task-1"));

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/black_forest_labs/v1/flux-2-pro");
    assert_service_identity(&request);
    assert_eq!(request.body["prompt"], "a vendor HTTP probe");
    assert_eq!(request.body["aspect_ratio"], "16:9");
}

#[tokio::test]
async fn alibaba_speech_reads_the_nested_audio_url_from_the_raw_envelope() {
    let vendor = start_mock_vendor(
        r#"{"output":{"audio":{"url":"https://cdn.example/ali.mp3"},"finish_reason":"stop"},"request_id":"req-1"}"#,
    )
    .await;
    let provider = VoiceGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Voice, "speech"),
            &command(
                "qwen3-tts-flash",
                serde_json::json!({ "vendor": "alibaba", "voiceId": "Cherry" }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the alibaba speech call");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the nested audio url is parsed into a result");
    assert_eq!(snapshot.url.as_deref(), Some("https://cdn.example/ali.mp3"));

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(
        request.path,
        "/alibaba/api/v1/services/audio/tts/SpeechSynthesizer"
    );
    assert_service_identity(&request);
    assert_eq!(request.body["model"], "qwen3-tts-flash");
    assert_eq!(request.body["input"]["text"], "a vendor HTTP probe");
    assert_eq!(request.body["input"]["voice"], "Cherry");
}

#[tokio::test]
async fn bytedance_speech_sends_required_headers_and_aggregates_ndjson_audio() {
    let vendor = start_mock_vendor(
        "{\"code\":0,\"data\":\"AA==\",\"sequence\":1}\n{\"code\":20000000,\"sequence\":2}\n",
    )
    .await;
    let provider = VoiceGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Voice, "speech"),
            &command(
                "seed-tts-2.0",
                serde_json::json!({
                    "vendor": "bytedance",
                    "voiceId": "zh_female_cancan_mars"
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the bytedance speech call");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the aggregated audio bytes become a data URI result");
    assert_eq!(snapshot.url.as_deref(), Some("data:audio/mpeg;base64,AA=="));

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/bytedance/api/v3/tts/unidirectional");
    assert_service_identity(&request);
    assert!(
        request.headers.contains("x-api-resource-id: seed-tts-2.0"),
        "Seed TTS requires the resource id header, headers: {}",
        request.headers
    );
    assert!(request.headers.contains("x-api-request-id: "));
    assert_eq!(request.body["req_params"]["text"], "a vendor HTTP probe");
    assert_eq!(
        request.body["req_params"]["speaker"],
        "zh_female_cancan_mars"
    );
    assert_eq!(request.body["req_params"]["model"], "seed-tts-2.0");
    assert_eq!(request.body["req_params"]["audio_params"]["format"], "mp3");
    assert_eq!(
        request.body["req_params"]["audio_params"]["sample_rate"],
        24000
    );
}

#[tokio::test]
async fn bytedance_image_creation_calls_the_byte_dance_image_route() {
    let vendor =
        start_mock_vendor(r#"{"created":1,"data":[{"url":"https://cdn.example/bd.png"}]}"#).await;
    let provider = ImageGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Image, "text_to_image"),
            &command(
                "doubao-seedream-4-0-250828",
                serde_json::json!({
                    "vendor": "bytedance",
                    "generationConfig": { "size": "2048x2048" }
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the bytedance image call");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(outcome.record.source_provider.as_deref(), Some("bytedance"));
    let snapshot = outcome.results[0]
        .resource_snapshot
        .as_ref()
        .expect("the vendor image url is parsed into a result");
    assert_eq!(snapshot.url.as_deref(), Some("https://cdn.example/bd.png"));

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/bytedance/api/v3/images/generations");
    assert_service_identity(&request);
    assert_eq!(request.body["model"], "doubao-seedream-4-0-250828");
    assert_eq!(request.body["prompt"], "a vendor HTTP probe");
    assert_eq!(request.body["size"], "2048x2048");
}

#[tokio::test]
async fn bytedance_video_creation_calls_the_byte_dance_content_task_route() {
    let vendor = start_mock_vendor(r#"{"id":"bd-task-1"}"#).await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");

    let outcome = provider
        .dispatch(
            &record(GenerationModality::Video, "text_to_video"),
            &command(
                "doubao-seedance-2-0-260128",
                serde_json::json!({
                    "vendor": "bytedance",
                    "generationConfig": {
                        "resolution": "720p",
                        "durationSeconds": 5,
                        "aspectRatio": "16:9"
                    }
                }),
            ),
            &context(),
        )
        .await
        .expect("the mock vendor answered the bytedance video call");
    assert_eq!(outcome.record.status, GenerationStatus::Running);
    assert_eq!(outcome.record.source_job_id.as_deref(), Some("bd-task-1"));
    assert_eq!(outcome.record.source_provider.as_deref(), Some("bytedance"));

    let request = vendor.take();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/bytedance/api/v3/contents/generations/tasks");
    assert_service_identity(&request);
    assert_eq!(request.body["model"], "doubao-seedance-2-0-260128");
    assert_eq!(request.body["content"][0]["type"], "text");
    assert_eq!(request.body["content"][0]["text"], "a vendor HTTP probe");
    assert_eq!(request.body["resolution"], "720p");
    assert_eq!(request.body["duration"], 5);
    assert_eq!(request.body["ratio"], "16:9");
}

// ---------------------------------------------------------------------------
// async query / result-read contracts
// ---------------------------------------------------------------------------

fn running_task(record: GenerationRecord, vendor: &str, task_id: &str) -> GenerationRecord {
    let mut record = record;
    record.status = GenerationStatus::Running;
    record.source_provider = Some(vendor.to_string());
    record.source_job_id = Some(task_id.to_string());
    record
}

fn single_result_url(
    outcome: &sdkwork_intelligence_generations_service::ports::GenerationDispatchOutcome,
) -> String {
    outcome.results[0]
        .resource_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.url.clone())
        .expect("the polled vendor media url is parsed into a result")
}

#[tokio::test]
async fn alibaba_video_retrieve_reads_the_task_output() {
    let vendor = start_mock_vendor(
        r#"{"output":{"task_id":"ali-task-1","task_status":"SUCCEEDED","video_url":"https://cdn.example/ali.mp4"}}"#,
    )
    .await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let task = running_task(
        record(GenerationModality::Video, "text_to_video"),
        "alibaba",
        "ali-task-1",
    );

    let outcome = provider
        .retrieve(&task, &context())
        .await
        .expect("the mock vendor answered the alibaba task query")
        .expect("a retrieve outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(single_result_url(&outcome), "https://cdn.example/ali.mp4");

    let request = vendor.take();
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/alibaba/api/v1/tasks/ali-task-1");
    assert_service_identity(&request);
}

#[tokio::test]
async fn black_forest_labs_image_retrieve_settles_with_the_sample_url() {
    let vendor = start_mock_vendor(
        r#"{"id":"bfl-task-1","status":"Ready","result":{"sample":"https://cdn.example/bfl.png"}}"#,
    )
    .await;
    let provider = ImageGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let task = running_task(
        record(GenerationModality::Image, "text_to_image"),
        "black_forest_labs",
        "bfl-task-1",
    );

    let outcome = provider
        .retrieve(&task, &context())
        .await
        .expect("the mock vendor answered the black forest labs result query")
        .expect("a retrieve outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(single_result_url(&outcome), "https://cdn.example/bfl.png");

    let request = vendor.take();
    assert_eq!(request.method, "GET");
    assert_eq!(
        request.path,
        "/black_forest_labs/v1/get_result?id=bfl-task-1"
    );
    assert_service_identity(&request);
}

#[tokio::test]
async fn runway_video_retrieve_reads_the_task_output_and_sends_version_header() {
    let vendor = start_mock_vendor(
        r#"{"id":"runway-task-1","status":"SUCCEEDED","output":["https://cdn.example/runway.mp4"]}"#,
    )
    .await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let task = running_task(
        record(GenerationModality::Video, "text_to_video"),
        "runway",
        "runway-task-1",
    );

    let outcome = provider
        .retrieve(&task, &context())
        .await
        .expect("the mock vendor answered the runway task query")
        .expect("a retrieve outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(
        single_result_url(&outcome),
        "https://cdn.example/runway.mp4"
    );

    let request = vendor.take();
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/runway/v1/tasks/runway-task-1");
    assert_service_identity(&request);
    assert!(
        request.headers.contains("x-runway-version: 2024-11-06"),
        "runway task reads require the version header, headers: {}",
        request.headers
    );
}

#[tokio::test]
async fn pixverse_video_retrieve_reads_the_result_envelope() {
    let vendor = start_mock_vendor(
        r#"{"ErrCode":0,"Resp":{"video_id":4242,"status":1,"url":"https://cdn.example/pix.webm"}}"#,
    )
    .await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let task = running_task(
        record(GenerationModality::Video, "text_to_video"),
        "pixverse",
        "4242",
    );

    let outcome = provider
        .retrieve(&task, &context())
        .await
        .expect("the mock vendor answered the pixverse result query")
        .expect("a retrieve outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(single_result_url(&outcome), "https://cdn.example/pix.webm");

    let request = vendor.take();
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/pixverse/openapi/v2/video/result/4242");
    assert_service_identity(&request);
    assert!(
        request
            .headers
            .lines()
            .any(|line| line.starts_with("ai-trace-id: ")),
        "pixverse result reads require the trace header, headers: {}",
        request.headers
    );
}

#[tokio::test]
async fn xai_video_retrieve_reads_the_video_url() {
    let vendor = start_mock_vendor(
        r#"{"request_id":"xai-req-1","status":"done","model":"grok-imagine-video","video":{"url":"https://cdn.example/xai.mp4"}}"#,
    )
    .await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let task = running_task(
        record(GenerationModality::Video, "text_to_video"),
        "xai",
        "xai-req-1",
    );

    let outcome = provider
        .retrieve(&task, &context())
        .await
        .expect("the mock vendor answered the xai video query")
        .expect("a retrieve outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(single_result_url(&outcome), "https://cdn.example/xai.mp4");

    let request = vendor.take();
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/xai/v1/videos/xai-req-1");
    assert_service_identity(&request);
}

#[tokio::test]
async fn zhipu_video_retrieve_reads_the_video_result() {
    let vendor = start_mock_vendor(
        r#"{"id":"zhipu-task-1","task_status":"SUCCESS","model":"cogvideox-3","video_result":[{"url":"https://cdn.example/zhipu.mp4"}]}"#,
    )
    .await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let task = running_task(
        record(GenerationModality::Video, "text_to_video"),
        "zhipu",
        "zhipu-task-1",
    );

    let outcome = provider
        .retrieve(&task, &context())
        .await
        .expect("the mock vendor answered the zhipu async-result query")
        .expect("a retrieve outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(single_result_url(&outcome), "https://cdn.example/zhipu.mp4");

    let request = vendor.take();
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/zhipu/api/paas/v4/async-result/zhipu-task-1");
    assert_service_identity(&request);
}

#[tokio::test]
async fn luma_video_retrieve_reads_the_assets_video() {
    let vendor = start_mock_vendor(
        r#"{"id":"luma-task-1","state":"completed","model":"ray-3.2","assets":{"video":"https://cdn.example/luma.mp4"}}"#,
    )
    .await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let task = running_task(
        record(GenerationModality::Video, "text_to_video"),
        "luma_ai",
        "luma-task-1",
    );

    let outcome = provider
        .retrieve(&task, &context())
        .await
        .expect("the mock vendor answered the luma generation query")
        .expect("a retrieve outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(single_result_url(&outcome), "https://cdn.example/luma.mp4");

    let request = vendor.take();
    assert_eq!(request.method, "GET");
    assert_eq!(
        request.path,
        "/luma_ai/dream-machine/v1/generations/luma-task-1"
    );
    assert_service_identity(&request);
}

#[tokio::test]
async fn minimax_video_retrieve_queries_the_task_then_retrieves_the_file_url() {
    let vendor = start_mock_vendor(
        r#"{"task_id":"mm-task-1","status":"Success","file_id":"mm-file-1","file":{"file_id":"mm-file-1","download_url":"https://cdn.example/mm.mp4"}}"#,
    )
    .await;
    let provider = VideoGenerationProviderAdapter::new(gateway(&vendor.base_url), "openai");
    let task = running_task(
        record(GenerationModality::Video, "text_to_video"),
        "minimax",
        "mm-task-1",
    );

    let outcome = provider
        .retrieve(&task, &context())
        .await
        .expect("the mock vendor answered the minimax task and file queries")
        .expect("a retrieve outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);
    assert_eq!(single_result_url(&outcome), "https://cdn.example/mm.mp4");

    let requests = vendor.take_all();
    assert_eq!(requests.len(), 2, "task query then file retrieve");
    assert_eq!(requests[0].method, "GET");
    assert_eq!(
        requests[0].path,
        "/minimax/v1/query/video_generation?task_id=mm-task-1"
    );
    assert_service_identity(&requests[0]);
    assert_eq!(requests[1].method, "GET");
    assert_eq!(
        requests[1].path,
        "/minimax/v1/files/retrieve?file_id=mm-file-1"
    );
    assert_service_identity(&requests[1]);
}

#[tokio::test]
async fn caller_dual_tokens_reach_suno_music_query_on_retrieve() {
    let vendor = start_mock_vendor(
        r#"{"status":"succeeded","task_id":"suno-task-9","tracks":[{"audio_url":"https://cdn.example/suno-track-9.mp3","duration":30.0}]}"#,
    )
    .await;
    let provider = MusicGenerationProviderAdapter::new(gateway(&vendor.base_url), "suno");
    let mut record = record(GenerationModality::Music, "text_to_music");
    record.source_provider = Some("suno".to_string());
    record.source_job_id = Some("suno-task-9".to_string());
    record.status = GenerationStatus::Running;
    let caller_context =
        context().with_caller(sdkwork_utils_rust::caller_identity::CallerCredentials::new(
            Some("caller-auth-token".to_string()),
            Some("caller-access-token".to_string()),
        ));

    let outcome = provider
        .retrieve(&record, &caller_context)
        .await
        .expect("the mock vendor answered the caller-bound music query")
        .expect("the query produces an outcome");
    assert_eq!(outcome.record.status, GenerationStatus::Succeeded);

    let request = vendor.take();
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/suno/v1/music/generations/suno-task-9");
    let headers = &request.headers;
    assert!(headers.contains("authorization: bearer caller-auth-token"));
    assert!(headers.contains("access-token: caller-access-token"));
    assert!(!headers.contains("x-api-key: mock-vendor-api-key"));
}
