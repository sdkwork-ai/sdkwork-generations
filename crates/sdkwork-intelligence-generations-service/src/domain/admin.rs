//! Backend-operations views for the generation queue and reconciliation
//! surfaces. These are operator-facing records, not app-user generation data.

use serde::{Deserialize, Serialize};

/// One queued/leased worker dispatch job.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GenerationDispatchJob {
    pub id: String,
    pub generation_id: String,
    pub source_provider: String,
    pub operation_type: String,
    pub status: String,
    pub attempt_count: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease_owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_attempt_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// One inbound provider callback/event receipt.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GenerationSourceEvent {
    pub id: String,
    pub source_provider: String,
    pub source_event_id: String,
    pub status: String,
    pub received_at: String,
}

/// Request to register a reconciliation run for one tenant and optional vendor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CreateReconciliationRunRequest {
    pub tenant_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_provider: Option<String>,
    pub operator_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
}

/// A reconciliation run accepted by the service.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReconciliationRun {
    pub id: String,
    pub tenant_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_provider: Option<String>,
    pub status: String,
    pub created_at: String,
}
