//! Service methods for the backend-operations API (dispatch jobs, provider
//! source events, and reconciliation run registration).

use crate::domain::admin::{
    CreateReconciliationRunRequest, GenerationDispatchJob, GenerationSourceEvent, ReconciliationRun,
};
use crate::domain::models::PageInfo;
use crate::error::GenerationsError;
use crate::ports::{ListDispatchJobsParams, ListSourceEventsParams};

use super::generations_service::{GenerationsService, GenerationsServiceState};

impl GenerationsService {
    /// List queued/leased provider dispatch jobs for operators.
    pub async fn list_dispatch_jobs(
        state: &GenerationsServiceState,
        mut params: ListDispatchJobsParams,
    ) -> Result<(Vec<GenerationDispatchJob>, PageInfo), GenerationsError> {
        let repository = state
            .admin_repository()
            .ok_or(GenerationsError::AdminNotConfigured)?;
        params.page_size = Some(params.page_size.unwrap_or(20).clamp(1, 200));
        let (items, next_cursor, has_more) = repository.list_dispatch_jobs(params).await?;
        Ok((items, PageInfo::cursor(next_cursor, has_more)))
    }

    /// Read one dispatch job by id.
    pub async fn get_dispatch_job(
        state: &GenerationsServiceState,
        id: &str,
    ) -> Result<GenerationDispatchJob, GenerationsError> {
        let repository = state
            .admin_repository()
            .ok_or(GenerationsError::AdminNotConfigured)?;
        repository
            .get_dispatch_job(id)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(id.to_string()))
    }

    /// List inbound provider source events for operators.
    pub async fn list_source_events(
        state: &GenerationsServiceState,
        mut params: ListSourceEventsParams,
    ) -> Result<(Vec<GenerationSourceEvent>, PageInfo), GenerationsError> {
        let repository = state
            .admin_repository()
            .ok_or(GenerationsError::AdminNotConfigured)?;
        params.page_size = Some(params.page_size.unwrap_or(50).clamp(1, 200));
        let (items, next_cursor, has_more) = repository.list_source_events(params).await?;
        Ok((items, PageInfo::cursor(next_cursor, has_more)))
    }

    /// Register a reconciliation run for a tenant and optional source provider.
    pub async fn create_reconciliation_run(
        state: &GenerationsServiceState,
        request: &CreateReconciliationRunRequest,
    ) -> Result<ReconciliationRun, GenerationsError> {
        if request.tenant_id.trim().is_empty() {
            return Err(GenerationsError::InvalidInput(
                "tenantId is required".to_string(),
            ));
        }
        if request.operator_id.trim().is_empty() {
            return Err(GenerationsError::InvalidInput(
                "operatorId is required".to_string(),
            ));
        }
        let repository = state
            .admin_repository()
            .ok_or(GenerationsError::AdminNotConfigured)?;
        repository.create_reconciliation_run(request).await
    }
}
