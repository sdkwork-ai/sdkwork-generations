//! Tool invocation routing for the kernel MCP provider.

use std::sync::{Arc, OnceLock};

use sdkwork_intelligence_generations_service::domain::models::{
    CreateGenerationCommandRequest, GenerationModality,
};

use crate::dto::{
    GenerateAvatarVideoInput, GenerateImageInput, GenerateMotionMimicryInput, GenerateMusicInput,
    GenerateSoundEffectInput, GenerateVideoExtendInput, GenerateVideoInput,
    GenerationRetrieveInput, SpeechOptionsInput, SynthesizeSpeechInput, TranscribeAudioInput,
    TranslateAudioInput,
};
use crate::port::GenerationsMcpPort;

/// Capability document served as the MCP capability resource.
pub const CAPABILITY_DOCUMENT: &str = "\
sdkwork-generations MCP capabilities

  Image generation: openai (gpt-image generations/edits), nano-banana/google (gemini), \
  vidu (reference-to-image), kling (image generation), volcengine/jimeng, bytedance \
  (seedream), minimax (image-01), alibaba (wanx), black_forest_labs (flux), runway, stability_ai \
  (stable image), xai (grok imagine), zhipu (cogview). Posters use the image generation actions.
  Video generation: openai (sora create/extend), google veo, kling, vidu \
  (text/image/reference/start-end/motion template), volcengine/jimeng, bytedance (seedance), \
  alibaba (wan/happywan), black_forest_labs (flux 3 video), luma_ai (dream machine), \
  minimax, pixverse, runway, xai (generation/extend), zhipu (cogvideox); \
  digital-human lip-sync (avatar, kling) and motion mimicry (kling/vidu) use the same \
  generation record pipeline.
  Speech synthesis: openai, elevenlabs, volcengine/jimeng, minimax, alibaba (dashscope tts), \
  bytedance (seed tts); transcription and translation via the OpenAI-compatible whisper \
  surface.
  Speech provider/model/voice choices and backend defaults: speech.options. Use its \
  selectable voices with the matching vendor; custom or cloned voice ids must stay on \
  their owning vendor. _catalog_dynamic is a vendor library marker, not a voice id.
  Music generation: suno, mureka, minimax, elevenlabs, stability_ai. Sound effects: \
  elevenlabs, kling, vidu, stability_ai.
  Video extension: the same video surfaces accept a source video (openai sora, xai).

Vendor dispatch happens through the cloudrouter media gateway (account-pool routed).
  Async vendors expose generation.*.retrieve tools: kling image/video/audio, vidu \
  image/video/audio, openai video, google veo, volcengine/jimeng video, bytedance video, suno music, mureka \
  music, alibaba image/video, black_forest_labs image/video, runway image/video, luma_ai \
  video, minimax video, pixverse video, xai video, and zhipu video. \
  A queued/running task is accepted work: poll the same generation id with the matching \
  retrieve tool; never create a second job because a poll timed out. A retrieve waits \
  for completion by default (budget clamped to ~2 minutes) and returns the final or \
  in-flight snapshot. Vendor-terminal failed/canceled statuses include their error detail.
  ";

/// Invoke a generations tool by its unnamespaced tool name.
pub fn invoke(
    port: &Arc<dyn GenerationsMcpPort>,
    tool_name: &str,
    arguments_json: &str,
) -> Result<String, String> {
    match tool_name {
        "image.create" => create_image(port, arguments_json),
        "image.retrieve" => retrieve(port, arguments_json),
        "video.create" => create_video(port, arguments_json),
        "video.extend" => create_video_extend(port, arguments_json),
        "video.avatar" => create_avatar_video(port, arguments_json),
        "video.motion" => create_motion_mimicry(port, arguments_json),
        "video.retrieve" => retrieve(port, arguments_json),
        "speech.create" => create_speech(port, arguments_json),
        "speech.options" => speech_options(port, arguments_json),
        "audio.transcribe" => create_transcription(port, arguments_json),
        "audio.translate" => create_translation(port, arguments_json),
        "music.create" => create_music(port, arguments_json),
        "music.retrieve" => retrieve(port, arguments_json),
        "sound-effect.generate" => create_sound_effect(port, arguments_json),
        other => Err(format!("generations tool {other:?} is not implemented")),
    }
}

fn create_image(
    port: &Arc<dyn GenerationsMcpPort>,
    arguments_json: &str,
) -> Result<String, String> {
    let input: GenerateImageInput = parse_arguments(arguments_json)?;
    let (operation_type, parameters) =
        crate::image_parameters(&input).map_err(|error| error.to_string())?;
    let command = crate::create_command(
        &tenant_id(),
        &input.prompt,
        input.model.as_deref(),
        parameters,
        None,
    );
    run_create(
        port,
        GenerationModality::Image,
        &operation_type,
        &command,
        input.idempotency_key.as_deref(),
    )
}

fn create_video(
    port: &Arc<dyn GenerationsMcpPort>,
    arguments_json: &str,
) -> Result<String, String> {
    let input: GenerateVideoInput = parse_arguments(arguments_json)?;
    let (operation_type, parameters) =
        crate::video_parameters(&input).map_err(|error| error.to_string())?;
    let command = crate::create_command(
        &tenant_id(),
        &input.prompt,
        input.model.as_deref(),
        parameters,
        None,
    );
    run_create(
        port,
        GenerationModality::Video,
        &operation_type,
        &command,
        input.idempotency_key.as_deref(),
    )
}

fn create_speech(
    port: &Arc<dyn GenerationsMcpPort>,
    arguments_json: &str,
) -> Result<String, String> {
    let input: SynthesizeSpeechInput = parse_arguments(arguments_json)?;
    let command = crate::create_command(
        &tenant_id(),
        &input.text,
        input.model.as_deref(),
        crate::speech_parameters(&input),
        None,
    );
    run_create(
        port,
        GenerationModality::Voice,
        "speech",
        &command,
        input.idempotency_key.as_deref(),
    )
}

fn speech_options(
    port: &Arc<dyn GenerationsMcpPort>,
    arguments_json: &str,
) -> Result<String, String> {
    let _input: SpeechOptionsInput = parse_arguments(arguments_json)?;
    let port = Arc::clone(port);
    blocking_runtime()
        .block_on(async move {
            port.list_speech_options()
                .await
                .map_err(|error| error.to_string())
        })
        .and_then(|options| serde_json::to_string(&options).map_err(|error| error.to_string()))
}

fn create_video_extend(
    port: &Arc<dyn GenerationsMcpPort>,
    arguments_json: &str,
) -> Result<String, String> {
    let input: GenerateVideoExtendInput = parse_arguments(arguments_json)?;
    let parameters = crate::video_extend_parameters(&input).map_err(|error| error.to_string())?;
    let command = crate::create_command(
        &tenant_id(),
        &input.prompt,
        input.model.as_deref(),
        parameters,
        None,
    );
    run_create(
        port,
        GenerationModality::Video,
        "video_extend",
        &command,
        input.idempotency_key.as_deref(),
    )
}

fn create_sound_effect(
    port: &Arc<dyn GenerationsMcpPort>,
    arguments_json: &str,
) -> Result<String, String> {
    let input: GenerateSoundEffectInput = parse_arguments(arguments_json)?;
    let command = crate::create_command(
        &tenant_id(),
        &input.prompt,
        input.model.as_deref(),
        crate::sound_effect_parameters(&input),
        None,
    );
    run_create(
        port,
        GenerationModality::Sfx,
        "sound_effects",
        &command,
        input.idempotency_key.as_deref(),
    )
}

fn create_avatar_video(
    port: &Arc<dyn GenerationsMcpPort>,
    arguments_json: &str,
) -> Result<String, String> {
    let input: GenerateAvatarVideoInput = parse_arguments(arguments_json)?;
    let mut parameters =
        crate::avatar_video_parameters(&input).map_err(|error| error.to_string())?;
    crate::insert_vendor(&mut parameters, input.vendor.as_deref());
    let command = crate::create_command(
        &tenant_id(),
        &input.prompt,
        input.model.as_deref(),
        parameters,
        None,
    );
    run_create(
        port,
        GenerationModality::Video,
        "avatar_video",
        &command,
        input.idempotency_key.as_deref(),
    )
}

fn create_motion_mimicry(
    port: &Arc<dyn GenerationsMcpPort>,
    arguments_json: &str,
) -> Result<String, String> {
    let input: GenerateMotionMimicryInput = parse_arguments(arguments_json)?;
    let mut parameters = crate::motion_mimicry_parameters(
        &input.reference_images,
        &input.reference_asset_ids,
        &input.reference_videos,
        &input.reference_assets,
    )
    .map_err(|error| error.to_string())?;
    crate::insert_vendor(&mut parameters, input.vendor.as_deref());
    let command = crate::create_command(
        &tenant_id(),
        &input.prompt,
        input.model.as_deref(),
        parameters,
        None,
    );
    run_create(
        port,
        GenerationModality::Video,
        "motion_mimicry",
        &command,
        input.idempotency_key.as_deref(),
    )
}

fn create_transcription(
    port: &Arc<dyn GenerationsMcpPort>,
    arguments_json: &str,
) -> Result<String, String> {
    let input: TranscribeAudioInput = parse_arguments(arguments_json)?;
    let parameters = crate::voice_analysis_parameters(
        &input.audio_url,
        input.language.as_deref(),
        input.response_format.as_deref(),
    );
    let command = crate::create_command(
        &tenant_id(),
        input.prompt.as_deref().unwrap_or_default(),
        input.model.as_deref(),
        parameters,
        None,
    );
    run_create(
        port,
        GenerationModality::Voice,
        "transcription",
        &command,
        input.idempotency_key.as_deref(),
    )
}

fn create_translation(
    port: &Arc<dyn GenerationsMcpPort>,
    arguments_json: &str,
) -> Result<String, String> {
    let input: TranslateAudioInput = parse_arguments(arguments_json)?;
    let parameters = crate::voice_analysis_parameters(
        &input.audio_url,
        input.language.as_deref(),
        input.response_format.as_deref(),
    );
    let command = crate::create_command(
        &tenant_id(),
        input.prompt.as_deref().unwrap_or_default(),
        input.model.as_deref(),
        parameters,
        None,
    );
    run_create(
        port,
        GenerationModality::Voice,
        "translation",
        &command,
        input.idempotency_key.as_deref(),
    )
}

fn create_music(
    port: &Arc<dyn GenerationsMcpPort>,
    arguments_json: &str,
) -> Result<String, String> {
    let input: GenerateMusicInput = parse_arguments(arguments_json)?;
    let (operation_type, parameters) = crate::music_parameters(&input);
    let command = crate::create_command(
        &tenant_id(),
        &input.prompt,
        input.model.as_deref(),
        parameters,
        None,
    );
    run_create(
        port,
        GenerationModality::Music,
        &operation_type,
        &command,
        input.idempotency_key.as_deref(),
    )
}

fn retrieve(port: &Arc<dyn GenerationsMcpPort>, arguments_json: &str) -> Result<String, String> {
    let input: GenerationRetrieveInput = parse_arguments(arguments_json)?;
    let generation_id = input.generation_id;
    let wait = input.wait.unwrap_or(true);
    let budget = crate::wait::clamp_wait_seconds(input.wait_timeout_seconds);
    blocking_runtime()
        .block_on(async move {
            let port = Arc::clone(port);
            let record = if wait {
                crate::wait::wait_for_settlement(&port, &generation_id, budget).await
            } else {
                port.get_generation(&generation_id).await
            }
            .map_err(|error| error.to_string())?;
            let (results, _) = port
                .list_results(
                    &generation_id,
                    sdkwork_intelligence_generations_service::ports::ListResultsParams {
                        generation_id: generation_id.clone(),
                        cursor: None,
                        page_size: Some(20),
                    },
                )
                .await
                .map_err(|error| error.to_string())?;
            Ok(crate::generation_payload(&record, &results))
        })
        .and_then(|payload| serde_json::to_string(&payload).map_err(|error| error.to_string()))
}

fn run_create(
    port: &Arc<dyn GenerationsMcpPort>,
    modality: GenerationModality,
    operation_type: &str,
    command: &CreateGenerationCommandRequest,
    idempotency_key: Option<&str>,
) -> Result<String, String> {
    let port = Arc::clone(port);
    let command = command.clone();
    let operation_type = operation_type.to_string();
    let idempotency_key = idempotency_key.map(str::to_string);
    blocking_runtime()
        .block_on(async move {
            let record = port
                .create_generation_with_key(
                    modality,
                    &operation_type,
                    &command,
                    idempotency_key.as_deref(),
                )
                .await
                .map_err(|error| error.to_string())?;
            let (results, _) = port
                .list_results(
                    &record.id,
                    sdkwork_intelligence_generations_service::ports::ListResultsParams {
                        generation_id: record.id.clone(),
                        cursor: None,
                        page_size: Some(20),
                    },
                )
                .await
                .map_err(|error| error.to_string())?;
            Ok(crate::generation_payload(&record, &results))
        })
        .and_then(|payload| serde_json::to_string(&payload).map_err(|error| error.to_string()))
}

fn parse_arguments<T>(arguments_json: &str) -> Result<T, String>
where
    T: serde::de::DeserializeOwned,
{
    if arguments_json.trim().is_empty() {
        return Err("tool arguments are required".to_string());
    }
    serde_json::from_str(arguments_json).map_err(|error| format!("invalid tool arguments: {error}"))
}

fn tenant_id() -> String {
    std::env::var("GENERATIONS_MCP_TENANT_ID").unwrap_or_else(|_| "0".to_string())
}

/// Dedicated multi-thread runtime for blocking kernel tool invocation.
fn blocking_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .expect("generations mcp kernel tokio runtime")
    })
}
