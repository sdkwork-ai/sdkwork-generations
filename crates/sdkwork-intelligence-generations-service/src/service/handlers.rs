//! HTTP handlers for the generations service.
//!
//! Implements all 20 endpoints exposed under `/app/v3/api/generations`.

use axum::extract::{Extension, Path, Query, State};
use axum::response::IntoResponse;
use serde_json::Value;

use crate::context::GenerationsRequestContext;
use crate::domain::models::{
    CreateGenerationCommandRequest, FavoriteGenerationRequest, GenerationActionRequest,
    SaveGenerationResultToAssetsRequest, SetStoragePreferenceRequest,
};
use crate::domain::pricing::GenerationPricingEstimateRequest;
use crate::error::GenerationsError;
use crate::ports::{ListResultsParams, ListTimelineParams};
use crate::service::generations_service::{GenerationsService, GenerationsServiceState};

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Build the full app-api router for the generations service.
pub fn build_app_routes() -> axum::Router<GenerationsServiceState> {
    axum::Router::new()
        // List
        .route(
            "/app/v3/api/generations",
            axum::routing::get(list_generations),
        )
        // Image generations
        .route(
            "/app/v3/api/generations/images/text_to_image",
            axum::routing::post(create_text_to_image),
        )
        .route(
            "/app/v3/api/generations/images/image_edit",
            axum::routing::post(create_image_edit),
        )
        // Video generations
        .route(
            "/app/v3/api/generations/videos/text_to_video",
            axum::routing::post(create_text_to_video),
        )
        .route(
            "/app/v3/api/generations/videos/image_to_video",
            axum::routing::post(create_image_to_video),
        )
        .route(
            "/app/v3/api/generations/videos/video_extend",
            axum::routing::post(create_video_extend),
        )
        .route(
            "/app/v3/api/generations/videos/avatar",
            axum::routing::post(create_avatar_video),
        )
        .route(
            "/app/v3/api/generations/videos/motion_mimicry",
            axum::routing::post(create_motion_mimicry),
        )
        // Music generations
        .route(
            "/app/v3/api/generations/music/text_to_music",
            axum::routing::post(create_text_to_music),
        )
        .route(
            "/app/v3/api/generations/music/lyrics_to_music",
            axum::routing::post(create_lyrics_to_music),
        )
        // Sound effects
        .route(
            "/app/v3/api/generations/sound_effects",
            axum::routing::post(create_sound_effects),
        )
        // Voice
        .route(
            "/app/v3/api/generations/voice/speech",
            axum::routing::post(create_speech),
        )
        .route(
            "/app/v3/api/generations/voice/transcription",
            axum::routing::post(create_transcription),
        )
        .route(
            "/app/v3/api/generations/voice/translation",
            axum::routing::post(create_translation),
        )
        .route(
            "/app/v3/api/generations/voice/options",
            axum::routing::get(get_voice_options),
        )
        // Single record
        .route(
            "/app/v3/api/generations/{generationId}",
            axum::routing::get(get_generation),
        )
        // Results
        .route(
            "/app/v3/api/generations/{generationId}/results",
            axum::routing::get(list_results),
        )
        // Timeline
        .route(
            "/app/v3/api/generations/{generationId}/timeline",
            axum::routing::get(list_timeline),
        )
        // Actions
        .route(
            "/app/v3/api/generations/{generationId}/cancel",
            axum::routing::post(cancel_generation),
        )
        .route(
            "/app/v3/api/generations/{generationId}/retry",
            axum::routing::post(retry_generation),
        )
        .route(
            "/app/v3/api/generations/{generationId}/favorite",
            axum::routing::post(favorite_generation),
        )
        // Save to assets
        .route(
            "/app/v3/api/generations/{generationId}/results/{resultId}/save_to_assets",
            axum::routing::post(save_to_assets),
        )
        // Pricing estimate (implementation injected by the composition host)
        .route(
            "/app/v3/api/generations/pricing/estimate",
            axum::routing::post(estimate_generation_pricing),
        )
        // Storage delivery auto-save preference (caller-scoped)
        .route(
            "/app/v3/api/generations/preferences/storage",
            axum::routing::get(get_storage_preference),
        )
        .route(
            "/app/v3/api/generations/preferences/storage",
            axum::routing::put(set_storage_preference),
        )
}

// ---------------------------------------------------------------------------
// Request / response helpers
// ---------------------------------------------------------------------------

fn trace_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn success(data: Value) -> axum::response::Response {
    success_with(axum::http::StatusCode::OK, data)
}

fn success_with(status: axum::http::StatusCode, data: Value) -> axum::response::Response {
    (
        status,
        axum::Json(serde_json::json!({
            "code": 0,
            "data": data,
            "traceId": trace_id()
        })),
    )
        .into_response()
}

fn failure(error: &GenerationsError) -> axum::response::Response {
    let status = axum::http::StatusCode::from_u16(error.status_code())
        .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    let code = error.platform_code();
    let trace_id = trace_id();
    // The structured log carries the full cause; the HTTP body carries the
    // same trace id plus a client-safe detail, stage and reason so a caller can
    // classify the failure without reading container logs.
    if status.is_server_error() {
        tracing::error!(
            error.code = code,
            http.status = status.as_u16(),
            error.failed_stage = error.failed_stage(),
            reason = %error,
            "generations request failed"
        );
    } else {
        tracing::warn!(
            error.code = code,
            http.status = status.as_u16(),
            error.failed_stage = error.failed_stage(),
            reason = %error,
            "generations request rejected"
        );
    }
    let mut problem = serde_json::json!({
        "type": format!("https://docs.sdkwork.com/problems/{code}"),
        "title": problem_title(status),
        "status": status.as_u16(),
        "detail": error.client_safe_detail(),
        "code": code,
        "traceId": trace_id,
        "i18nKey": format!("errors.result.{code}"),
        "failedStage": error.failed_stage(),
    });
    if let Some(reason) = error.client_safe_reason() {
        problem["reason"] = Value::String(reason);
    }
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/problem+json")],
        axum::Json(problem),
    )
        .into_response()
}

/// RFC 9457 title for a generations failure status.
fn problem_title(status: axum::http::StatusCode) -> &'static str {
    match status.as_u16() {
        400 => "Bad request",
        404 => "Not found",
        409 => "Conflict",
        429 => "Too many requests",
        501 => "Not implemented",
        502 => "Bad gateway",
        503 => "Service unavailable",
        _ => "Internal server error",
    }
}

/// Extract the request context from the request extension.
fn context_from_extension(context: &GenerationsRequestContext) -> GenerationsRequestContext {
    context.clone()
}

// ---------------------------------------------------------------------------
// Query params
// ---------------------------------------------------------------------------

#[derive(Debug, serde::Deserialize)]
pub struct ListGenerationsQuery {
    pub cursor: Option<String>,
    #[serde(rename = "page_size")]
    pub page_size: Option<i32>,
    pub status: Option<String>,
    pub modality: Option<String>,
    #[serde(rename = "operation_type")]
    pub operation_type: Option<String>,
    pub q: Option<String>,
    #[serde(rename = "conversation_id")]
    pub conversation_id: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
pub struct ListResultsQuery {
    pub cursor: Option<String>,
    #[serde(rename = "page_size")]
    pub page_size: Option<i32>,
}

#[derive(Debug, serde::Deserialize)]
pub struct ListTimelineQuery {
    pub cursor: Option<String>,
    #[serde(rename = "page_size")]
    pub page_size: Option<i32>,
}

// ---------------------------------------------------------------------------
// Endpoint handlers
// ---------------------------------------------------------------------------

/// GET /app/v3/api/generations — List generation records owned by the caller.
async fn list_generations(
    State(state): State<GenerationsServiceState>,
    Query(query): Query<ListGenerationsQuery>,
    Extension(extension): Extension<GenerationsRequestContext>,
) -> axum::response::Response {
    let context = context_from_extension(&extension);
    let params = crate::ports::ListGenerationsParams {
        cursor: query.cursor,
        page_size: query.page_size,
        status: query.status,
        modality: query.modality,
        operation_type: query.operation_type,
        q: query.q,
        conversation_id: query.conversation_id,
    };

    match GenerationsService::list_generations(&state, &context, params).await {
        Ok((items, page_info)) => {
            success(serde_json::json!({ "items": items, "pageInfo": page_info }))
        }
        Err(error) => failure(&error),
    }
}

/// GET /app/v3/api/generations/voice/options
///
/// Provider, model, voice and backend-default options for speech generation.
async fn get_voice_options(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
) -> axum::response::Response {
    let context = context_from_extension(&extension);
    match crate::service::speech_options::speech_options(&state, &context).await {
        Ok(options) => success(serde_json::to_value(options).unwrap_or(Value::Null)),
        Err(error) => failure(&error),
    }
}

/// POST /app/v3/api/generations/pricing/estimate
///
/// Credit estimate for one generation command, served through the pricing
/// port the composition host injects. An unconfigured port answers the
/// envelope with `PricingNotConfigured` (HTTP 501 semantics) so clients can
/// fall back to "unavailable" instead of a fabricated cost.
async fn estimate_generation_pricing(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
    axum::Json(body): axum::Json<GenerationPricingEstimateRequest>,
) -> axum::response::Response {
    let context = context_from_extension(&extension);
    match GenerationsService::estimate_pricing(&state, &context, &body).await {
        Ok(estimate) => success(serde_json::to_value(estimate).unwrap_or(Value::Null)),
        Err(error) => failure(&error),
    }
}

macro_rules! api_create {
    ($name:ident, $operation:literal, $modality:ident) => {
        async fn $name(
            State(state): State<GenerationsServiceState>,
            Extension(extension): Extension<GenerationsRequestContext>,
            headers: axum::http::HeaderMap,
            axum::Json(body): axum::Json<CreateGenerationCommandRequest>,
        ) -> axum::response::Response {
            create_api(
                state,
                extension,
                headers,
                body,
                $operation,
                crate::domain::models::GenerationModality::$modality,
            )
            .await
        }
    };
}

async fn create_text_to_image(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<CreateGenerationCommandRequest>,
) -> axum::response::Response {
    create_api(
        state,
        extension,
        headers,
        body,
        "text_to_image",
        crate::domain::models::GenerationModality::Image,
    )
    .await
}
api_create!(create_image_edit, "image_edit", Image);
api_create!(create_text_to_video, "text_to_video", Video);
api_create!(create_image_to_video, "image_to_video", Video);
api_create!(create_video_extend, "video_extend", Video);
api_create!(create_avatar_video, "avatar_video", Video);
api_create!(create_motion_mimicry, "motion_mimicry", Video);
api_create!(create_text_to_music, "text_to_music", Music);
api_create!(create_lyrics_to_music, "lyrics_to_music", Music);
api_create!(create_sound_effects, "sound_effects", Sfx);
api_create!(create_speech, "speech", Voice);
api_create!(create_transcription, "transcription", Voice);
api_create!(create_translation, "translation", Voice);

async fn create_api(
    state: GenerationsServiceState,
    extension: GenerationsRequestContext,
    headers: axum::http::HeaderMap,
    body: CreateGenerationCommandRequest,
    operation: &str,
    modality: crate::domain::models::GenerationModality,
) -> axum::response::Response {
    let key = match require_idempotency_key(&headers) {
        Ok(key) => key,
        Err(error) => return failure(&error),
    };
    let context = context_from_extension(&extension);
    match GenerationsService::create_generation_for_key(
        &state,
        &context,
        modality,
        operation,
        &body,
        Some(key),
    )
    .await
    {
        Ok(resp) => success_with(
            if operation == "sound_effects" {
                axum::http::StatusCode::CREATED
            } else {
                axum::http::StatusCode::ACCEPTED
            },
            serde_json::json!({ "item": resp }),
        ),
        Err(error) => failure(&error),
    }
}

/// Every POST mutation declares a required protocol Idempotency-Key. Enforce
/// the same bound at the HTTP edge for management actions as for creates.
fn require_idempotency_key(headers: &axum::http::HeaderMap) -> Result<&str, GenerationsError> {
    headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= 128)
        .ok_or_else(|| {
            GenerationsError::InvalidInput(
                "a non-empty Idempotency-Key of at most 128 characters is required".into(),
            )
        })
}

/// GET /app/v3/api/generations/{generationId}
async fn get_generation(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
    Path(generation_id): Path<String>,
) -> axum::response::Response {
    let context = context_from_extension(&extension);
    match GenerationsService::get_generation(&state, &context, &generation_id).await {
        Ok(record) => success(serde_json::json!({ "item": record })),
        Err(error) => failure(&error),
    }
}

/// GET /app/v3/api/generations/{generationId}/results
async fn list_results(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
    Path(generation_id): Path<String>,
    Query(query): Query<ListResultsQuery>,
) -> axum::response::Response {
    let context = context_from_extension(&extension);
    let params = ListResultsParams {
        generation_id: generation_id.clone(),
        cursor: query.cursor,
        page_size: query.page_size,
    };

    match GenerationsService::list_results(&state, &context, &generation_id, params).await {
        Ok((items, page_info)) => {
            success(serde_json::json!({ "items": items, "pageInfo": page_info }))
        }
        Err(error) => failure(&error),
    }
}

/// GET /app/v3/api/generations/{generationId}/timeline
async fn list_timeline(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
    Path(generation_id): Path<String>,
    Query(query): Query<ListTimelineQuery>,
) -> axum::response::Response {
    let context = context_from_extension(&extension);
    let params = ListTimelineParams {
        generation_id: generation_id.clone(),
        cursor: query.cursor,
        page_size: query.page_size,
    };

    match GenerationsService::list_timeline(&state, &context, &generation_id, params).await {
        Ok((items, page_info)) => {
            success(serde_json::json!({ "items": items, "pageInfo": page_info }))
        }
        Err(error) => failure(&error),
    }
}

/// POST /app/v3/api/generations/{generationId}/cancel
async fn cancel_generation(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
    Path(generation_id): Path<String>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<GenerationActionRequest>,
) -> axum::response::Response {
    let key = match require_idempotency_key(&headers) {
        Ok(key) => key,
        Err(error) => return failure(&error),
    };
    let context = context_from_extension(&extension);
    match GenerationsService::cancel_generation_for_key(
        &state,
        &context,
        &generation_id,
        body.reason.as_deref(),
        Some(key),
    )
    .await
    {
        Ok(record) => success(serde_json::json!({ "item": record })),
        Err(error) => failure(&error),
    }
}

/// POST /app/v3/api/generations/{generationId}/retry
async fn retry_generation(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
    Path(generation_id): Path<String>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<GenerationActionRequest>,
) -> axum::response::Response {
    let key = match require_idempotency_key(&headers) {
        Ok(key) => key,
        Err(error) => return failure(&error),
    };
    let context = context_from_extension(&extension);
    match GenerationsService::retry_generation_for_key(
        &state,
        &context,
        &generation_id,
        body.reason.as_deref(),
        Some(key),
    )
    .await
    {
        Ok(record) => success_with(
            axum::http::StatusCode::ACCEPTED,
            serde_json::json!({ "item": record }),
        ),
        Err(error) => failure(&error),
    }
}

/// POST /app/v3/api/generations/{generationId}/favorite
async fn favorite_generation(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
    Path(generation_id): Path<String>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<FavoriteGenerationRequest>,
) -> axum::response::Response {
    let key = match require_idempotency_key(&headers) {
        Ok(key) => key,
        Err(error) => return failure(&error),
    };
    let context = context_from_extension(&extension);
    match GenerationsService::favorite_generation_for_key(
        &state,
        &context,
        &generation_id,
        &body,
        Some(key),
    )
    .await
    {
        Ok(record) => success(serde_json::json!({ "item": record })),
        Err(error) => failure(&error),
    }
}

/// POST /app/v3/api/generations/{generationId}/results/{resultId}/save_to_assets
async fn save_to_assets(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
    Path((generation_id, result_id)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<SaveGenerationResultToAssetsRequest>,
) -> axum::response::Response {
    let key = match require_idempotency_key(&headers) {
        Ok(key) => key,
        Err(error) => return failure(&error),
    };
    let context = context_from_extension(&extension);
    match GenerationsService::save_to_assets_for_key(
        &state,
        &context,
        &generation_id,
        &result_id,
        &body,
        Some(key),
    )
    .await
    {
        Ok(result) => success(serde_json::json!({ "item": result })),
        Err(error) => failure(&error),
    }
}

/// GET /app/v3/api/generations/preferences/storage
async fn get_storage_preference(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
) -> axum::response::Response {
    let context = context_from_extension(&extension);
    match GenerationsService::get_storage_preference(&state, &context).await {
        Ok(preference) => success(serde_json::json!({ "item": preference })),
        Err(error) => failure(&error),
    }
}

/// PUT /app/v3/api/generations/preferences/storage
async fn set_storage_preference(
    State(state): State<GenerationsServiceState>,
    Extension(extension): Extension<GenerationsRequestContext>,
    axum::Json(body): axum::Json<SetStoragePreferenceRequest>,
) -> axum::response::Response {
    let context = context_from_extension(&extension);
    match GenerationsService::set_storage_preference(&state, &context, &body).await {
        Ok(preference) => success(serde_json::json!({ "item": preference })),
        Err(error) => failure(&error),
    }
}

#[cfg(test)]
mod idempotency_header_tests {
    use super::{failure, require_idempotency_key, success_with};
    use crate::error::GenerationsError;

    #[test]
    fn requires_a_non_empty_bounded_idempotency_key() {
        let mut headers = axum::http::HeaderMap::new();
        assert!(require_idempotency_key(&headers).is_err());
        headers.insert("idempotency-key", "   ".parse().unwrap());
        assert!(require_idempotency_key(&headers).is_err());
        headers.insert("idempotency-key", "x".repeat(129).parse().unwrap());
        assert!(require_idempotency_key(&headers).is_err());
        headers.insert("idempotency-key", "  key-1  ".parse().unwrap());
        assert_eq!(require_idempotency_key(&headers).unwrap(), "key-1");
    }

    #[tokio::test]
    async fn success_and_failure_responses_carry_contract_http_statuses() {
        let created = success_with(
            axum::http::StatusCode::CREATED,
            serde_json::json!({ "item": {} }),
        );
        assert_eq!(created.status(), axum::http::StatusCode::CREATED);
        for (error, status, code, stage) in [
            (
                GenerationsError::InvalidInput("bad".into()),
                400,
                40001,
                "invalid_input",
            ),
            (
                GenerationsError::NotFound("missing".into()),
                404,
                40401,
                "not_found",
            ),
            (
                GenerationsError::Conflict("clash".into()),
                409,
                40901,
                "conflict",
            ),
            (
                GenerationsError::RateLimited("slow".into()),
                429,
                42901,
                "rate_limited",
            ),
            (
                GenerationsError::Provider("vendor".into()),
                502,
                50201,
                "provider_error",
            ),
            (
                GenerationsError::PricingNotConfigured,
                501,
                50101,
                "pricing_not_configured",
            ),
        ] {
            let response = failure(&error);
            assert_eq!(response.status().as_u16(), status);
            assert_eq!(
                response
                    .headers()
                    .get(axum::http::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok()),
                Some("application/problem+json")
            );
            let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["code"].as_i64(), Some(code));
            assert_eq!(json["status"].as_u64(), Some(status.into()));
            assert_eq!(json["failedStage"].as_str(), Some(stage));
            assert_eq!(
                json["type"].as_str(),
                Some(format!("https://docs.sdkwork.com/problems/{code}").as_str())
            );
            assert!(json["traceId"]
                .as_str()
                .is_some_and(|value| !value.is_empty()));
            assert!(json["detail"]
                .as_str()
                .is_some_and(|value| !value.is_empty()));
        }
        let internal = failure(&GenerationsError::Internal(
            "column secret_table.column does not exist".into(),
        ));
        let body = axum::body::to_bytes(internal.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["detail"], "An internal error occurred");
        assert!(json.get("reason").is_none());
    }
}
