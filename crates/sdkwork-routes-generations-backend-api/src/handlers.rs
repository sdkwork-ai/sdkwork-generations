//! Backend API handlers for generations.

use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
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
) -> axum::response::Response {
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
) -> axum::response::Response {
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
) -> axum::response::Response {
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
) -> axum::response::Response {
    match GenerationsService::create_reconciliation_run(&state, &body).await {
        Ok(run) => success_with(
            axum::http::StatusCode::CREATED,
            serde_json::json!({ "item": run }),
        ),
        Err(error) => failure(&error),
    }
}

fn success(data: serde_json::Value) -> axum::response::Response {
    success_with(axum::http::StatusCode::OK, data)
}

fn success_with(
    status: axum::http::StatusCode,
    data: serde_json::Value,
) -> axum::response::Response {
    (status, axum::Json(serde_json::json!({
        "code": 0,
        "data": data,
        "traceId": uuid::Uuid::new_v4().to_string()
    }))).into_response()
}

fn failure(error: &GenerationsError) -> axum::response::Response {
    let status = axum::http::StatusCode::from_u16(error.status_code())
        .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    (status, axum::Json(serde_json::json!({
        "code": error.platform_code(),
        "message": error.to_string(),
        "traceId": uuid::Uuid::new_v4().to_string()
    }))).into_response()
}

#[cfg(test)]
mod response_status_tests {
    use super::{failure, success_with};
    use sdkwork_intelligence_generations_service::error::GenerationsError;

    #[test]
    fn admin_responses_carry_contract_http_statuses() {
        assert_eq!(
            success_with(axum::http::StatusCode::CREATED, serde_json::json!({ "item": {} })).status(),
            axum::http::StatusCode::CREATED
        );
        assert_eq!(
            failure(&GenerationsError::InvalidInput("bad".into())).status(),
            axum::http::StatusCode::BAD_REQUEST
        );
        assert_eq!(
            failure(&GenerationsError::NotFound("missing".into())).status(),
            axum::http::StatusCode::NOT_FOUND
        );
        assert_eq!(
            failure(&GenerationsError::Conflict("clash".into())).status(),
            axum::http::StatusCode::CONFLICT
        );
    }
}
