//! Backend API handlers for generations.

use axum::extract::{Path, Query, State};
use serde::Deserialize;

use sdkwork_intelligence_generations_service::domain::admin::CreateReconciliationRunRequest;
use sdkwork_intelligence_generations_service::error::GenerationsError;
use sdkwork_intelligence_generations_service::ports::{
    ListDispatchJobsParams, ListSourceEventsParams,
};
use sdkwork_intelligence_generations_service::{GenerationsHttpState, GenerationsService};

/// Build the backend-api router.
pub(super) fn build_backend_routes() -> axum::Router<GenerationsHttpState> {
    axum::Router::new()
        .route(
            "/backend/v3/api/generations/dispatch_jobs",
            axum::routing::get(list_dispatch_jobs),
        )
        .route(
            "/backend/v3/api/generations/dispatch_jobs/{dispatch_job_id}",
            axum::routing::get(get_dispatch_job),
        )
        .route(
            "/backend/v3/api/generations/source_events",
            axum::routing::get(list_source_events),
        )
        .route(
            "/backend/v3/api/generations/reconciliation/runs",
            axum::routing::post(create_reconciliation_run),
        )
}

#[derive(Debug, Deserialize)]
pub struct ListDispatchJobsQuery {
    pub cursor: Option<String>,
    pub page_size: Option<i32>,
    pub status: Option<String>,
    pub lease_owner: Option<String>,
}

async fn list_dispatch_jobs(
    State(state): State<GenerationsHttpState>,
    Query(query): Query<ListDispatchJobsQuery>,
) -> axum::Json<serde_json::Value> {
    match GenerationsService::list_dispatch_jobs(
        &state,
        ListDispatchJobsParams {
            cursor: query.cursor,
            page_size: query.page_size,
            status: query.status,
            lease_owner: query.lease_owner,
        },
    )
    .await
    {
        Ok((items, page_info)) => success(serde_json::json!({
            "items": items,
            "pageInfo": page_info
        })),
        Err(error) => failure(&error),
    }
}

async fn get_dispatch_job(
    State(state): State<GenerationsHttpState>,
    Path(dispatch_job_id): Path<String>,
) -> axum::Json<serde_json::Value> {
    match GenerationsService::get_dispatch_job(&state, &dispatch_job_id).await {
        Ok(item) => success(serde_json::json!({ "item": item })),
        Err(error) => failure(&error),
    }
}

#[derive(Debug, Deserialize)]
pub struct ListSourceEventsQuery {
    pub cursor: Option<String>,
    pub page_size: Option<i32>,
    pub source_provider: Option<String>,
    pub status: Option<String>,
}

async fn list_source_events(
    State(state): State<GenerationsHttpState>,
    Query(query): Query<ListSourceEventsQuery>,
) -> axum::Json<serde_json::Value> {
    match GenerationsService::list_source_events(
        &state,
        ListSourceEventsParams {
            cursor: query.cursor,
            page_size: query.page_size,
            source_provider: query.source_provider,
            status: query.status,
        },
    )
    .await
    {
        Ok((items, page_info)) => success(serde_json::json!({
            "items": items,
            "pageInfo": page_info
        })),
        Err(error) => failure(&error),
    }
}

async fn create_reconciliation_run(
    State(state): State<GenerationsHttpState>,
    axum::Json(body): axum::Json<CreateReconciliationRunRequest>,
) -> axum::Json<serde_json::Value> {
    match GenerationsService::create_reconciliation_run(&state, &body).await {
        Ok(run) => axum::Json(serde_json::json!({
            "code": 0,
            "data": { "item": run },
            "traceId": uuid::Uuid::new_v4().to_string()
        })),
        Err(error) => failure(&error),
    }
}

fn success(data: serde_json::Value) -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({
        "code": 0,
        "data": data,
        "traceId": uuid::Uuid::new_v4().to_string()
    }))
}

fn failure(error: &GenerationsError) -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({
        "code": error.platform_code(),
        "message": error.to_string(),
        "traceId": uuid::Uuid::new_v4().to_string()
    }))
}
