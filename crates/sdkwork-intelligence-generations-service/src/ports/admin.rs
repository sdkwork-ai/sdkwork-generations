//! Persistence ports for the generations backend-operations API.

use async_trait::async_trait;

use crate::domain::admin::{
    CreateReconciliationRunRequest, GenerationDispatchJob, GenerationSourceEvent, ReconciliationRun,
};
use crate::error::GenerationsError;

/// Filters for the dispatch-job operator listing.
#[derive(Debug, Clone, Default)]
pub struct ListDispatchJobsParams {
    pub cursor: Option<String>,
    pub page_size: Option<i32>,
    pub status: Option<String>,
    pub lease_owner: Option<String>,
}

/// Filters for the provider source-event inbox listing.
#[derive(Debug, Clone, Default)]
pub struct ListSourceEventsParams {
    pub cursor: Option<String>,
    pub page_size: Option<i32>,
    pub source_provider: Option<String>,
    pub status: Option<String>,
}

/// Operator-only reads and reconciliation registration.
#[async_trait]
pub trait GenerationAdminRepository: Send + Sync {
    /// List dispatch jobs in newest-first keyset order.
    async fn list_dispatch_jobs(
        &self,
        params: ListDispatchJobsParams,
    ) -> Result<(Vec<GenerationDispatchJob>, Option<String>, bool), GenerationsError>;

    /// Resolve one dispatch job by id.
    async fn get_dispatch_job(
        &self,
        id: &str,
    ) -> Result<Option<GenerationDispatchJob>, GenerationsError>;

    /// List inbound source events in newest-first keyset order.
    async fn list_source_events(
        &self,
        params: ListSourceEventsParams,
    ) -> Result<(Vec<GenerationSourceEvent>, Option<String>, bool), GenerationsError>;

    /// Persist an accepted reconciliation run.
    async fn create_reconciliation_run(
        &self,
        request: &CreateReconciliationRunRequest,
    ) -> Result<ReconciliationRun, GenerationsError>;
}
