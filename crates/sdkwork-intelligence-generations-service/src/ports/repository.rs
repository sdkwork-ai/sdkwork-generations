//! Repository port interfaces for the generations domain.
//!
//! Repositories encapsulate persistence operations for generation records,
//! results, and timeline events. Concrete implementations (e.g. PostgreSQL)
//! are injected at the assembly layer.

use async_trait::async_trait;
use serde_json::Value;

use crate::domain::delivery::GenerationDeliverySnapshot;
use crate::domain::models::{
    GenerationAttempt, GenerationRecord, GenerationResult, GenerationTimelineEvent,
};
use crate::error::GenerationsError;

// ---------------------------------------------------------------------------
// Generation record repository
// ---------------------------------------------------------------------------

/// Parameters for creating a new generation record.
#[derive(Debug, Clone)]
pub struct CreateGenerationParams {
    pub tenant_id: String,
    pub user_id: String,
    /// Conversation grouping key persisted in `generation_record.conversation_id`.
    pub conversation_id: Option<String>,
    pub modality: String,
    pub operation_type: String,
    pub source_provider: Option<String>,
    pub source_job_id: Option<String>,
    pub prompt_preview: Option<String>,
    /// Owning organization, when the subject boundary provides one.
    pub organization_id: Option<String>,
    /// Command parameter snapshot persisted in `generation_record.parameter_snapshot`.
    pub metadata: Value,
    /// Input asset references persisted in `generation_record.input_refs_json`.
    pub input_asset_ids: Vec<String>,
}

/// Tenant and user that own a generation record.
///
/// Every app-surface read and action carries this scope, so a request can only
/// resolve records created by its own signed-in account. Generation records are
/// personal creative history: a tenant id alone is not an ownership boundary,
/// because several accounts can share one tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationOwnerScope {
    /// Authenticated tenant id.
    pub tenant_id: String,
    /// Authenticated user id.
    pub user_id: String,
    /// Authenticated organization boundary; tenant-global access is `"0"`.
    pub organization_id: Option<String>,
}

/// Result of atomically claiming a caller's creation key.
pub enum CreationReservation {
    Create { id: String },
    Replay(GenerationRecord),
    Conflict,
}

/// Result of claiming an idempotent management-action key.
pub enum ActionReservation {
    /// The caller owns the key and may execute the action.
    Proceed,
    /// The same request already completed; return the stored response.
    Replay(Value),
    /// The key was used for a different request or is still in flight.
    Conflict,
}

/// Parameters for listing generation records.
///
/// The owner scope travels separately from these filters so a caller cannot
/// widen a page by supplying another tenant or user value.
#[derive(Debug, Clone, Default)]
pub struct ListGenerationsParams {
    pub cursor: Option<String>,
    pub page_size: Option<i32>,
    pub status: Option<String>,
    pub modality: Option<String>,
    pub operation_type: Option<String>,
    pub q: Option<String>,
    /// Restrict the page to one conversation grouping key.
    pub conversation_id: Option<String>,
}

/// Repository port for generation aggregate persistence.
#[async_trait]
pub trait GenerationRepository: Send + Sync {
    /// Create a new generation record.
    async fn create(
        &self,
        params: CreateGenerationParams,
    ) -> Result<GenerationRecord, GenerationsError>;

    /// Insert a generation with a preallocated id, scoped to its authenticated
    /// owner. The default preserves test-only implementations; production
    /// overrides this to ensure the reservation and row share its idempotency key.
    async fn create_scoped(
        &self,
        _scope: &GenerationOwnerScope,
        id: String,
        params: CreateGenerationParams,
    ) -> Result<GenerationRecord, GenerationsError> {
        let _ = id;
        self.create(params).await
    }

    /// Atomically reserve a request key in the caller's tenant/user/org scope,
    /// with an exact command fingerprint. Implementations must not dispatch and
    /// must return the existing record for the same request.
    async fn reserve_creation(
        &self,
        scope: &GenerationOwnerScope,
        key: &str,
        fingerprint: &str,
        modality: &str,
        operation_type: &str,
    ) -> Result<CreationReservation, GenerationsError>;

    /// Retrieve one record owned by the scoped tenant and user.
    async fn get_for_owner(
        &self,
        scope: &GenerationOwnerScope,
        id: &str,
    ) -> Result<Option<GenerationRecord>, GenerationsError>;

    /// List records owned by the scoped tenant and user with cursor pagination.
    async fn list(
        &self,
        scope: &GenerationOwnerScope,
        params: ListGenerationsParams,
    ) -> Result<(Vec<GenerationRecord>, Option<String>, bool), GenerationsError>;

    /// Non-terminal generation records across all owners for the background
    /// reconciliation worker, oldest updated first.
    ///
    /// Read/list request paths must never poll vendors per row; the worker is
    /// the single bounded place that calls provider retrieval for pending
    /// records. Implementations without background polling may keep the empty
    /// default.
    async fn list_pending_for_reconciliation(
        &self,
        _limit: i64,
    ) -> Result<Vec<GenerationRecord>, GenerationsError> {
        Ok(Vec::new())
    }

    /// Cancel a generation owned by the scoped tenant and user.
    async fn cancel(
        &self,
        scope: &GenerationOwnerScope,
        id: &str,
        reason: Option<&str>,
    ) -> Result<Option<GenerationRecord>, GenerationsError>;

    /// Retry a failed or canceled generation owned by the scoped tenant and user.
    async fn retry(
        &self,
        scope: &GenerationOwnerScope,
        id: &str,
        reason: Option<&str>,
    ) -> Result<Option<GenerationRecord>, GenerationsError>;

    /// Load the creation command snapshot needed to re-dispatch a retry.
    /// Test-only repositories may omit it; production stores it at creation.
    async fn retry_snapshot(
        &self,
        _scope: &GenerationOwnerScope,
        _id: &str,
    ) -> Result<Option<Value>, GenerationsError> {
        Ok(None)
    }

    /// Set the favorite flag on a generation owned by the scoped tenant and user.
    async fn set_favorite(
        &self,
        scope: &GenerationOwnerScope,
        id: &str,
        favorite: bool,
    ) -> Result<Option<GenerationRecord>, GenerationsError>;

    /// Persist provider-assigned state (status, source job id, result count,
    /// error) after a dispatch or retrieval. Returns the refreshed record.
    ///
    /// Internal dispatch/refresh path: callers already resolved the record
    /// through an owner-scoped read, so this write stays keyed by record id.
    async fn update_provider_state(
        &self,
        params: UpdateGenerationProviderStateParams,
    ) -> Result<Option<GenerationRecord>, GenerationsError>;

    /// Begin a dispatch attempt for a record (`trigger` is `create` or
    /// `retry`). Production allocates the next attempt number and writes the
    /// traceability row atomically; implementations that do not keep an
    /// attempt log may keep the default (`None`).
    async fn begin_attempt(
        &self,
        _generation_id: &str,
        _trigger: &str,
        _requested_model: Option<&str>,
    ) -> Result<Option<i32>, GenerationsError> {
        Ok(None)
    }

    /// Sync the current (latest) attempt with the provider identity, status,
    /// error and result count a dispatch or retrieval produced.
    async fn update_current_attempt(
        &self,
        _generation_id: &str,
        _params: UpdateGenerationAttemptParams,
    ) -> Result<(), GenerationsError> {
        Ok(())
    }

    /// Attempt history for a generation (newest first). Traceability read;
    /// scoped to the owner so one account can never read another's attempts.
    async fn list_attempts(
        &self,
        _scope: &GenerationOwnerScope,
        _generation_id: &str,
    ) -> Result<Vec<GenerationAttempt>, GenerationsError> {
        Ok(Vec::new())
    }

    /// Persist the storage-center delivery snapshot resolved for a generation.
    /// Production upserts the row keyed by `generation_id`; implementations
    /// without a delivery table may keep the default (no-op), which means the
    /// caller falls back to the cost-saving `remote_only` default.
    async fn save_delivery_snapshot(
        &self,
        _snapshot: &GenerationDeliverySnapshot,
    ) -> Result<(), GenerationsError> {
        Ok(())
    }

    /// Read the persisted delivery snapshot of a generation, when one exists.
    async fn get_delivery_snapshot(
        &self,
        _generation_id: &str,
    ) -> Result<Option<GenerationDeliverySnapshot>, GenerationsError> {
        Ok(None)
    }

    /// Atomically claim a management-action idempotency key for one owner and
    /// request fingerprint. Implementations must not execute the action.
    async fn reserve_action(
        &self,
        _scope: &GenerationOwnerScope,
        _key: &str,
        _operation: &str,
        _generation_id: &str,
        _fingerprint: &str,
    ) -> Result<ActionReservation, GenerationsError> {
        Ok(ActionReservation::Proceed)
    }

    /// Store the completed response so later replays return the same value.
    async fn complete_action(
        &self,
        _scope: &GenerationOwnerScope,
        _key: &str,
        _operation: &str,
        _response: &Value,
    ) -> Result<(), GenerationsError> {
        Ok(())
    }

    /// Release a pending claim after the action failed before producing a
    /// response, so a retry with the same key may proceed.
    async fn release_action(
        &self,
        _scope: &GenerationOwnerScope,
        _key: &str,
        _operation: &str,
    ) -> Result<(), GenerationsError> {
        Ok(())
    }

    /// The caller's automatic Drive sync switch; `None` when never set.
    async fn get_auto_save_preference(
        &self,
        _scope: &GenerationOwnerScope,
    ) -> Result<Option<bool>, GenerationsError> {
        Ok(None)
    }

    /// Persist the caller's automatic Drive sync switch.
    async fn set_auto_save_preference(
        &self,
        _scope: &GenerationOwnerScope,
        _enabled: bool,
    ) -> Result<(), GenerationsError> {
        Ok(())
    }
}

/// Provider-assigned state to persist on a generation record.
#[derive(Debug, Clone, Default)]
pub struct UpdateGenerationProviderStateParams {
    pub id: String,
    pub status: Option<String>,
    pub source_job_id: Option<String>,
    /// Vendor surface that owns the task; the refresh path routes polling by
    /// this column, so async vendors persist the resolved vendor here.
    pub source_provider: Option<String>,
    pub result_count: Option<i32>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    /// When true, clears a previously stored provider error.
    pub clear_error: bool,
}

/// Provider-assigned state to sync onto the current generation attempt.
#[derive(Debug, Clone, Default)]
pub struct UpdateGenerationAttemptParams {
    pub source_provider: Option<String>,
    pub source_job_id: Option<String>,
    pub status: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub result_count: Option<i32>,
    /// When true, clears a previously stored error on the attempt.
    pub clear_error: bool,
}

// ---------------------------------------------------------------------------
// Generation result repository
// ---------------------------------------------------------------------------

/// Parameters for listing generation results.
#[derive(Debug, Clone, Default)]
pub struct ListResultsParams {
    pub generation_id: String,
    pub cursor: Option<String>,
    pub page_size: Option<i32>,
}

/// Repository port for generation result persistence.
#[async_trait]
pub trait GenerationResultRepository: Send + Sync {
    /// Persist a new generation result.
    async fn create(&self, result: &GenerationResult)
        -> Result<GenerationResult, GenerationsError>;

    /// Retrieve a single generation result by id.
    async fn get(
        &self,
        generation_id: &str,
        result_id: &str,
    ) -> Result<Option<GenerationResult>, GenerationsError>;

    /// List generation results with cursor pagination.
    async fn list(
        &self,
        params: ListResultsParams,
    ) -> Result<(Vec<GenerationResult>, Option<String>, bool), GenerationsError>;

    /// Batch-load results for every generation id in `generation_ids`, grouped
    /// by generation id and ordered oldest-first per generation.
    ///
    /// Implementations MUST run one set-based query (`WHERE generation_id =
    /// ANY($1)`) so list hydration costs a constant number of statements
    /// regardless of page size (`LIST_QUERY_SPEC` §3.2/§6).
    async fn list_for_generations(
        &self,
        generation_ids: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<GenerationResult>>, GenerationsError>;

    /// Update a generation result (e.g. after saving to assets).
    async fn update(&self, result: &GenerationResult)
        -> Result<GenerationResult, GenerationsError>;

    /// Replace the results of one generation with the given settled outcome.
    ///
    /// Production implementations delete the generation's previous result
    /// rows and insert the new set in one transaction, so a concurrent poll or
    /// a retry can never accumulate duplicate/stale media for the record. The
    /// default keeps the historical append behaviour for simple test doubles.
    async fn replace_for_generation(
        &self,
        _generation_id: &str,
        results: &[GenerationResult],
    ) -> Result<(), GenerationsError> {
        for result in results {
            self.create(result).await?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Timeline repository
// ---------------------------------------------------------------------------

/// Parameters for listing timeline events.
#[derive(Debug, Clone, Default)]
pub struct ListTimelineParams {
    pub generation_id: String,
    pub cursor: Option<String>,
    pub page_size: Option<i32>,
}

/// Repository port for generation timeline event persistence.
#[async_trait]
pub trait TimelineRepository: Send + Sync {
    /// Append a timeline event for a generation.
    async fn append(
        &self,
        event: &GenerationTimelineEvent,
    ) -> Result<GenerationTimelineEvent, GenerationsError>;

    /// List timeline events for a generation with cursor pagination.
    async fn list(
        &self,
        params: ListTimelineParams,
    ) -> Result<(Vec<GenerationTimelineEvent>, Option<String>, bool), GenerationsError>;
}
