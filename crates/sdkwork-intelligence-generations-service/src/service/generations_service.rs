//! Core generations service implementation.

use std::sync::Arc;

use crate::config::GenerationsConfig;
use crate::context::GenerationsRequestContext;
use crate::domain::delivery::{
    GenerationDeliveryMode, GenerationDeliverySnapshot, GenerationDeliveryState,
};
use crate::domain::models::{
    CreateGenerationCommandRequest, FavoriteGenerationRequest, GenerationAttempt,
    GenerationCommandResponse, GenerationModality, GenerationRecord, GenerationRecordListItem,
    GenerationResult, GenerationStatus, GenerationStoragePreference, GenerationTimelineEvent,
    PageInfo, SaveGenerationResultToAssetsRequest, SetStoragePreferenceRequest,
};
use crate::domain::pricing::{
    GenerationPricingError, GenerationPricingEstimate, GenerationPricingEstimateRequest,
    GenerationPricingPort, GenerationPricingScope, UnconfiguredGenerationPricingPort,
};
use crate::error::GenerationsError;
use crate::ports::{
    ActionReservation, AssetPort, CreationReservation, DefaultRemoteOnlyDeliveryResolver,
    GenerationAdminRepository, GenerationDeliveryResolveRequest, GenerationDeliveryResolver,
    GenerationDispatchOutcome, GenerationDriveDeliveryOutcome, GenerationDriveDeliveryPort,
    GenerationOwnerScope, GenerationProvider, GenerationRepository, GenerationResultRepository,
    GenerationUsageFact, GenerationUsagePort, GenerationUsageSource, ListGenerationsParams,
    ListResultsParams, ListTimelineParams, SpeechCatalogPort, TimelineRepository,
    UnconfiguredGenerationDriveDeliveryPort, UpdateGenerationAttemptParams,
    UpdateGenerationProviderStateParams,
};

pub use super::handlers::build_app_routes;

/// Maximum prompt preview length persisted on the record.
const PROMPT_PREVIEW_MAX_CHARS: usize = 200;

// ---------------------------------------------------------------------------
// Service state
// ---------------------------------------------------------------------------

/// Shared service state for HTTP handlers.
#[derive(Clone)]
pub struct GenerationsServiceState {
    repository: Arc<dyn GenerationRepository>,
    result_repository: Arc<dyn GenerationResultRepository>,
    timeline_repository: Arc<dyn TimelineRepository>,
    config: Arc<GenerationsConfig>,
    providers: Arc<Vec<Box<dyn GenerationProvider>>>,
    asset_port: Arc<dyn AssetPort>,
    usage_port: Arc<dyn GenerationUsagePort>,
    pricing_port: Arc<dyn GenerationPricingPort>,
    admin_repository: Option<Arc<dyn GenerationAdminRepository>>,
    speech_catalog: Option<Arc<dyn SpeechCatalogPort>>,
    delivery_resolver: Arc<dyn GenerationDeliveryResolver>,
    drive_delivery_port: Arc<dyn GenerationDriveDeliveryPort>,
}

impl GenerationsServiceState {
    /// Create a new service state.
    ///
    /// The pricing port defaults to [`UnconfiguredGenerationPricingPort`];
    /// hosts that own a pricing engine wire a real implementation through
    /// [`GenerationsServiceState::with_pricing_port`].
    pub fn new(
        repository: Arc<dyn GenerationRepository>,
        result_repository: Arc<dyn GenerationResultRepository>,
        timeline_repository: Arc<dyn TimelineRepository>,
        config: Arc<GenerationsConfig>,
        providers: Arc<Vec<Box<dyn GenerationProvider>>>,
        asset_port: Arc<dyn AssetPort>,
        usage_port: Arc<dyn GenerationUsagePort>,
    ) -> Self {
        Self {
            repository,
            result_repository,
            timeline_repository,
            config,
            providers,
            asset_port,
            usage_port,
            pricing_port: Arc::new(UnconfiguredGenerationPricingPort),
            admin_repository: None,
            speech_catalog: None,
            delivery_resolver: Arc::new(DefaultRemoteOnlyDeliveryResolver),
            drive_delivery_port: Arc::new(UnconfiguredGenerationDriveDeliveryPort),
        }
    }

    /// Replace the pricing port (builder style) so the composition host can
    /// inject its own credit-estimation implementation.
    pub fn with_pricing_port(mut self, pricing_port: Arc<dyn GenerationPricingPort>) -> Self {
        self.pricing_port = pricing_port;
        self
    }

    /// Wire the operator-facing dispatch/source-event/reconciliation repository.
    pub fn with_admin_repository(
        mut self,
        admin_repository: Arc<dyn GenerationAdminRepository>,
    ) -> Self {
        self.admin_repository = Some(admin_repository);
        self
    }

    /// Wire the speech voice-catalog reader used by the options endpoint.
    pub fn with_speech_catalog_port(mut self, speech_catalog: Arc<dyn SpeechCatalogPort>) -> Self {
        self.speech_catalog = Some(speech_catalog);
        self
    }

    /// Wire the storage-center delivery policy resolver. Without one, every
    /// generation keeps the cost-saving `remote_only` default (vendor URL
    /// only, nothing is copied into Drive or the asset catalog).
    pub fn with_delivery_resolver(
        mut self,
        delivery_resolver: Arc<dyn GenerationDeliveryResolver>,
    ) -> Self {
        self.delivery_resolver = delivery_resolver;
        self
    }

    /// Wire the executor that copies `to_drive` results into SDKWork Drive.
    /// Without one, a `to_drive` policy marks its delivery as failed rather
    /// than pretending the media was copied.
    pub fn with_drive_delivery_port(
        mut self,
        drive_delivery_port: Arc<dyn GenerationDriveDeliveryPort>,
    ) -> Self {
        self.drive_delivery_port = drive_delivery_port;
        self
    }

    /// The speech catalog port, when this composition mounted it.
    pub fn speech_catalog(&self) -> Option<&Arc<dyn SpeechCatalogPort>> {
        self.speech_catalog.as_ref()
    }

    /// Get the operator repository, when this deployment mounted the backend API.
    pub fn admin_repository(&self) -> Option<&Arc<dyn GenerationAdminRepository>> {
        self.admin_repository.as_ref()
    }

    /// Get a reference to the pricing port.
    pub fn pricing_port(&self) -> &Arc<dyn GenerationPricingPort> {
        &self.pricing_port
    }

    /// Get a reference to the repository.
    pub fn repository(&self) -> &Arc<dyn GenerationRepository> {
        &self.repository
    }

    /// Get a reference to the result repository.
    pub fn result_repository(&self) -> &Arc<dyn GenerationResultRepository> {
        &self.result_repository
    }

    /// Get a reference to the timeline repository.
    pub fn timeline_repository(&self) -> &Arc<dyn TimelineRepository> {
        &self.timeline_repository
    }

    /// Get a reference to the config.
    pub fn config(&self) -> &GenerationsConfig {
        &self.config
    }

    /// Get a reference to the providers.
    pub fn providers(&self) -> &[Box<dyn GenerationProvider>] {
        &self.providers
    }

    /// Get a reference to the asset port.
    pub fn asset_port(&self) -> &Arc<dyn AssetPort> {
        &self.asset_port
    }

    /// Get a reference to the usage port.
    pub fn usage_port(&self) -> &Arc<dyn GenerationUsagePort> {
        &self.usage_port
    }
}

// ---------------------------------------------------------------------------
// Service
// ---------------------------------------------------------------------------

/// Outcome of one bounded background reconciliation pass over pending
/// generations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PendingReconciliationReport {
    /// Non-terminal records selected for polling in this pass.
    pub scanned: usize,
    /// Records that reached a terminal status during this pass.
    pub settled: usize,
    /// Records still non-terminal after polling (vendor had no update yet).
    pub pending: usize,
}

/// Core generations service.
///
/// All methods are stateless with respect to the service instance; the shared
/// state and request context are passed explicitly.
pub struct GenerationsService;

impl GenerationsService {
    // -- Pricing estimation -------------------------------------------------

    /// Estimate the credit consumption of one generation command.
    ///
    /// Delegates to the state's pricing port; the port's error taxonomy maps
    /// onto HTTP semantics in the handler (`NotConfigured` 闁?501, `Backend`
    /// 闁?503). Unpriced commands are a successful response with
    /// `priced: false`, not an error: the estimate is advisory and a pricing
    /// gap is a diagnosis, not a server fault.
    pub async fn estimate_pricing(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        request: &GenerationPricingEstimateRequest,
    ) -> Result<GenerationPricingEstimate, GenerationsError> {
        let scope = GenerationPricingScope {
            tenant_id: context.http.tenant_id.clone(),
            organization_id: context.http.organization_id.clone(),
            user_id: context.http.user_id.clone(),
        };
        state
            .pricing_port
            .estimate(request, &scope)
            .await
            .map_err(|error| match error {
                GenerationPricingError::NotConfigured => GenerationsError::PricingNotConfigured,
                GenerationPricingError::Backend(message) => GenerationsError::Pricing(message),
            })
    }

    // -- Create generation --------------------------------------------------

    /// Create a generation by dispatching to the appropriate provider.
    ///
    /// This is the unified entry point for all creation endpoints. It persists
    /// a queued generation record, dispatches the command to the resolved
    /// provider, then persists the provider outcome (results, timeline events,
    /// metering usage) before returning the refreshed record.
    pub async fn create_generation(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        modality: GenerationModality,
        operation_type: &str,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation_for_key(state, context, modality, operation_type, command, None)
            .await
    }

    /// Atomically reserve an API create before any billable provider dispatch.
    /// A replay only resolves the existing owned record; it never resubmits the
    /// operation. Scope comes solely from the authenticated request context.
    pub async fn create_generation_for_key(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        modality: GenerationModality,
        operation_type: &str,
        command: &CreateGenerationCommandRequest,
        key: Option<&str>,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        validate_creation_parameters(&command.parameters)?;
        validate_operation_inputs(modality.clone(), operation_type, command)?;
        // Validate provider availability before reserving an idempotency key.
        // A deployment without this capability must not leave a phantom owned
        // generation behind which future retries can only replay.
        let vendor = resolve_provider(state, &modality, operation_type)?
            .vendor()
            .to_string();
        if key.is_some_and(|value| value.trim().is_empty() || value.chars().count() > 128) {
            return Err(GenerationsError::InvalidInput(
                "idempotencyKey must contain 1 to 128 characters".into(),
            ));
        }
        if let Some(key) = key {
            let scope = owner_scope(context);
            let fingerprint = serde_json::to_string(&(
                modality.to_string(),
                operation_type,
                &command.tenant_id,
                &command.organization_id,
                &command.prompt,
                &command.model,
                &command.parameters,
                &command.conversation_id,
                &command.input_asset_ids,
            ))
            .map_err(|error| {
                GenerationsError::InvalidInput(format!(
                    "cannot fingerprint generation command: {error}"
                ))
            })?;
            let modality_name = modality.to_string();
            let reservation = state
                .repository
                .reserve_creation(
                    &scope,
                    key.trim(),
                    &fingerprint,
                    &modality_name,
                    operation_type,
                )
                .await?;
            match reservation {
                CreationReservation::Replay(record) => {
                    return Ok(GenerationCommandResponse { generation: record })
                }
                CreationReservation::Conflict => {
                    return Err(GenerationsError::Conflict(
                        "idempotency key was already used for a different request".into(),
                    ))
                }
                CreationReservation::Create { id } => {
                    let params = command.scoped_create_params(
                        &scope,
                        modality.clone(),
                        operation_type,
                        Some(vendor.clone()),
                        Some(truncate_preview(&command.prompt)),
                        command_metadata(command),
                    );
                    let mut created = state.repository.create_scoped(&scope, id, params).await?;
                    return Self::dispatch_reserved(
                        state,
                        context,
                        modality,
                        operation_type,
                        command,
                        &mut created,
                    )
                    .await;
                }
            }
        }
        let scope = owner_scope(context);
        let params = command.scoped_create_params(
            &scope,
            modality.clone(),
            operation_type,
            Some(vendor),
            Some(truncate_preview(&command.prompt)),
            command_metadata(command),
        );
        let mut created = state
            .repository
            .create_scoped(
                &scope,
                format!("generation:{}", uuid::Uuid::new_v4()),
                params,
            )
            .await?;
        Self::dispatch_reserved(
            state,
            context,
            modality,
            operation_type,
            command,
            &mut created,
        )
        .await
    }

    async fn dispatch_reserved(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        modality: GenerationModality,
        operation_type: &str,
        command: &CreateGenerationCommandRequest,
        created: &mut GenerationRecord,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        let provider = resolve_provider(state, &modality, operation_type)?;
        created.source_provider = Some(provider.vendor().to_string());
        state
            .repository
            .update_provider_state(UpdateGenerationProviderStateParams {
                id: created.id.clone(),
                source_provider: created.source_provider.clone(),
                ..Default::default()
            })
            .await?;
        // Resolve the storage-center delivery policy while the creating caller's
        // verified credentials are in hand; completion then applies the persisted
        // snapshot (remote_only by default: vendor reference only, nothing is
        // copied into Drive or the asset catalog).
        resolve_delivery_snapshot(state, context, created, &modality).await;
        let attempt_no =
            begin_generation_attempt(state, &created.id, "create", command.model.as_deref()).await;
        let created = created.clone();
        state
            .timeline_repository
            .append(&GenerationTimelineEvent {
                id: format!("{id}:dispatch", id = created.id),
                generation_id: created.id.clone(),
                event_type: "generation.dispatched".to_string(),
                message: Some(format!(
                    "generation dispatched to provider {vendor}",
                    vendor = provider.vendor()
                )),
                payload: Some(serde_json::json!({
                    "vendor": provider.vendor(),
                    "operationType": operation_type,
                    "modality": modality.to_string(),
                    "attemptNo": attempt_no
                })),
                created_at: now_iso(),
            })
            .await
            .ok();
        let outcome = match provider.dispatch(&created, command, context).await {
            Ok(outcome) => outcome,
            Err(error) => {
                state
                    .repository
                    .update_provider_state(UpdateGenerationProviderStateParams {
                        id: created.id.clone(),
                        status: Some(GenerationStatus::Failed.to_string()),
                        error_code: Some(error.platform_code().to_string()),
                        error_message: Some(error.to_string()),
                        ..Default::default()
                    })
                    .await
                    .ok();
                fail_current_attempt(
                    state,
                    &created.id,
                    &error.platform_code().to_string(),
                    &error.to_string(),
                )
                .await;
                return Err(error);
            }
        };
        let final_record = persist_outcome(state, outcome, GenerationUsageSource::Dispatch).await?;
        deliver_results_to_drive(state, context, &final_record).await;
        Self::auto_save_results(state, context, &final_record).await;
        Ok(GenerationCommandResponse {
            generation: final_record,
        })
    }

    /// Convenience entry for text-to-image.
    pub async fn create_text_to_image(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Image,
            "text_to_image",
            command,
        )
        .await
    }

    /// Convenience entry for image edit.
    pub async fn create_image_edit(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Image,
            "image_edit",
            command,
        )
        .await
    }

    /// Convenience entry for text-to-video.
    pub async fn create_text_to_video(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Video,
            "text_to_video",
            command,
        )
        .await
    }

    /// Convenience entry for image-to-video.
    pub async fn create_image_to_video(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Video,
            "image_to_video",
            command,
        )
        .await
    }

    /// Convenience entry for video extend.
    pub async fn create_video_extend(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Video,
            "video_extend",
            command,
        )
        .await
    }

    /// Convenience entry for avatar (digital human) video.
    pub async fn create_avatar_video(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Video,
            "avatar_video",
            command,
        )
        .await
    }

    /// Convenience entry for motion mimicry video.
    pub async fn create_motion_mimicry(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Video,
            "motion_mimicry",
            command,
        )
        .await
    }

    /// Convenience entry for text-to-music.
    pub async fn create_text_to_music(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Music,
            "text_to_music",
            command,
        )
        .await
    }

    /// Convenience entry for lyrics-to-music.
    pub async fn create_lyrics_to_music(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Music,
            "lyrics_to_music",
            command,
        )
        .await
    }

    /// Convenience entry for sound effects generation.
    pub async fn create_sound_effects(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Sfx,
            "sound_effects",
            command,
        )
        .await
    }

    /// Convenience entry for speech synthesis.
    pub async fn create_speech(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(state, context, GenerationModality::Voice, "speech", command).await
    }

    /// Convenience entry for voice transcription.
    pub async fn create_transcription(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Voice,
            "transcription",
            command,
        )
        .await
    }

    /// Convenience entry for voice translation.
    pub async fn create_translation(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        command: &CreateGenerationCommandRequest,
    ) -> Result<GenerationCommandResponse, GenerationsError> {
        Self::create_generation(
            state,
            context,
            GenerationModality::Voice,
            "translation",
            command,
        )
        .await
    }

    // -- Read ---------------------------------------------------------------

    /// Get a generation record by id.
    ///
    /// Non-terminal records are refreshed against the dispatching provider
    /// first so async tasks surface their latest status and results. A refresh
    /// that yields nothing leaves the stored record in place; `NotFound` is
    /// reserved for ids the repository does not know.
    pub async fn get_generation(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        id: &str,
    ) -> Result<GenerationRecord, GenerationsError> {
        let scope = owner_scope(context);
        let record = state
            .repository
            .get_for_owner(&scope, id)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(id.to_string()))?;
        let refreshed = refresh_pending_generation(state, context, record.clone()).await;
        Ok(refreshed.unwrap_or(record))
    }

    /// List generation records owned by the authenticated user.
    ///
    /// The page is scoped to the caller's tenant and user id: generation
    /// history is personal, and filtering by tenant alone showed one account's
    /// creative sessions to every other account in the same tenant.
    ///
    /// A page read performs one repository list and one batched results lookup
    /// keyed by the page ids, and never contacts providers per row
    /// (`LIST_QUERY_SPEC` §3.2). Non-terminal async records settle through the
    /// background reconciliation worker
    /// (`reconcile_pending_generations`) or a single-record read, so the
    /// external-call count of a list request is constant regardless of how
    /// many pending rows the page contains.
    pub async fn list_generations(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        params: ListGenerationsParams,
    ) -> Result<(Vec<GenerationRecordListItem>, PageInfo), GenerationsError> {
        let scope = owner_scope(context);
        let (items, next_cursor, has_more) = state.repository.list(&scope, params).await?;
        let generation_ids: Vec<String> = items.iter().map(|record| record.id.clone()).collect();
        let mut results_by_generation = if generation_ids.is_empty() {
            std::collections::HashMap::new()
        } else {
            state
                .result_repository
                .list_for_generations(&generation_ids)
                .await?
        };
        let hydrated = items
            .into_iter()
            .map(|generation| {
                let results = results_by_generation
                    .remove(&generation.id)
                    .unwrap_or_default();
                GenerationRecordListItem {
                    generation,
                    results,
                }
            })
            .collect();
        Ok((hydrated, PageInfo::cursor(next_cursor, has_more)))
    }

    /// Poll non-terminal generations once in a bounded background batch.
    ///
    /// This is the only path that polls providers for multiple records; page
    /// reads never call a vendor per row. The worker runs outside request
    /// handling with the record owner's scope so drive delivery and auto-save
    /// still bind tenant + organization + user.
    pub async fn reconcile_pending_generations(
        state: &GenerationsServiceState,
        limit: i64,
    ) -> Result<PendingReconciliationReport, GenerationsError> {
        let batch = limit.clamp(1, 200);
        let records = state
            .repository
            .list_pending_for_reconciliation(batch)
            .await?;
        let mut report = PendingReconciliationReport {
            scanned: records.len(),
            ..PendingReconciliationReport::default()
        };
        for record in records {
            let context = GenerationsRequestContext::from_parts_with_organization(
                record.tenant_id.clone(),
                record.organization_id.clone(),
                record.user_id.clone(),
                format!("generations-reconcile-{}", record.id),
            );
            let updated = refresh_pending_generation(state, &context, record.clone())
                .await
                .unwrap_or(record);
            if matches!(
                updated.status,
                GenerationStatus::Succeeded | GenerationStatus::Failed | GenerationStatus::Canceled
            ) {
                report.settled += 1;
            } else {
                report.pending += 1;
            }
        }
        Ok(report)
    }

    /// List results for a generation owned by the authenticated user.
    ///
    /// Non-terminal generations are refreshed against the dispatching provider
    /// first so newly finished async tasks return their results.
    pub async fn list_results(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        generation_id: &str,
        params: ListResultsParams,
    ) -> Result<(Vec<GenerationResult>, PageInfo), GenerationsError> {
        let scope = owner_scope(context);
        let record = state
            .repository
            .get_for_owner(&scope, generation_id)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(generation_id.to_string()))?;
        // Best effort: the stored results are returned either way.
        let _ = refresh_pending_generation(state, context, record).await;
        let params = ListResultsParams {
            generation_id: generation_id.to_string(),
            ..params
        };
        let (items, next_cursor, has_more) = state.result_repository.list(params).await?;
        Ok((items, PageInfo::cursor(next_cursor, has_more)))
    }

    /// List timeline events for a generation owned by the authenticated user.
    pub async fn list_timeline(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        generation_id: &str,
        params: ListTimelineParams,
    ) -> Result<
        (
            Vec<crate::domain::models::GenerationTimelineEvent>,
            PageInfo,
        ),
        GenerationsError,
    > {
        let scope = owner_scope(context);
        let record = state
            .repository
            .get_for_owner(&scope, generation_id)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(generation_id.to_string()))?;
        let _ = refresh_pending_generation(state, context, record).await;
        let params = ListTimelineParams {
            generation_id: generation_id.to_string(),
            ..params
        };
        let (items, next_cursor, has_more) = state.timeline_repository.list(params).await?;
        Ok((items, PageInfo::cursor(next_cursor, has_more)))
    }

    // -- Actions ------------------------------------------------------------

    /// Cancel a generation owned by the authenticated user.
    pub async fn cancel_generation(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        id: &str,
        reason: Option<&str>,
    ) -> Result<GenerationRecord, GenerationsError> {
        Self::cancel_generation_for_key(state, context, id, reason, None).await
    }

    /// Cancel with the protocol idempotency key. A replay of the same key and
    /// request returns the originally recorded result without mutating again.
    pub async fn cancel_generation_for_key(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        id: &str,
        reason: Option<&str>,
        key: Option<&str>,
    ) -> Result<GenerationRecord, GenerationsError> {
        let scope = owner_scope(context);
        state
            .repository
            .get_for_owner(&scope, id)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(id.to_string()))?;
        let key = normalize_action_key(key)?;
        if let Some(key) = key {
            let fingerprint = action_fingerprint(&serde_json::json!({
                "operation": "cancel", "generationId": id, "reason": reason
            }))?;
            if let Some(value) =
                claim_action(state, &scope, Some(key), "cancel", id, &fingerprint).await?
            {
                return decode_action_replay(value, "cancel");
            }
        }
        match state.repository.cancel(&scope, id, reason).await {
            Ok(Some(record)) => {
                remember_action(state, &scope, key, "cancel", &record).await?;
                Ok(record)
            }
            Ok(None) => {
                abandon_action(state, &scope, key, "cancel").await;
                Err(GenerationsError::NotFound(id.to_string()))
            }
            Err(error) => {
                abandon_action(state, &scope, key, "cancel").await;
                Err(error)
            }
        }
    }

    /// Retry a generation owned by the authenticated user.
    pub async fn retry_generation(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        id: &str,
        reason: Option<&str>,
    ) -> Result<GenerationRecord, GenerationsError> {
        Self::retry_generation_for_key(state, context, id, reason, None).await
    }

    /// Retry with the protocol idempotency key and a proper conflict for a
    /// generation that is not in a retryable terminal state.
    pub async fn retry_generation_for_key(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        id: &str,
        reason: Option<&str>,
        key: Option<&str>,
    ) -> Result<GenerationRecord, GenerationsError> {
        let scope = owner_scope(context);
        let current = state
            .repository
            .get_for_owner(&scope, id)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(id.to_string()))?;
        let previous_source_job_id = current.source_job_id.clone();
        let previous_source_provider = current.source_provider.clone();
        let key = normalize_action_key(key)?;
        if let Some(key) = key {
            let fingerprint = action_fingerprint(&serde_json::json!({
                "operation": "retry", "generationId": id, "reason": reason
            }))?;
            if let Some(value) =
                claim_action(state, &scope, Some(key), "retry", id, &fingerprint).await?
            {
                return decode_action_replay(value, "retry");
            }
        }
        if !matches!(
            current.status,
            GenerationStatus::Failed | GenerationStatus::Canceled
        ) {
            abandon_action(state, &scope, key, "retry").await;
            return Err(GenerationsError::Conflict(
                "only a failed or canceled generation can be retried".to_string(),
            ));
        }
        let provider = match resolve_provider(state, &current.modality, &current.operation_type) {
            Ok(provider) => provider,
            Err(error) => {
                abandon_action(state, &scope, key, "retry").await;
                return Err(error);
            }
        };
        let snapshot = match state.repository.retry_snapshot(&scope, id).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                abandon_action(state, &scope, key, "retry").await;
                return Err(error);
            }
        };
        let command = retry_command(&current, context, snapshot);
        match state.repository.retry(&scope, id, reason).await {
            Ok(Some(record)) => {
                let attempt_no =
                    begin_generation_attempt(state, &record.id, "retry", command.model.as_deref())
                        .await;
                state
                    .timeline_repository
                    .append(&GenerationTimelineEvent {
                        id: format!("{}:retry:{}", record.id, uuid::Uuid::new_v4()),
                        generation_id: record.id.clone(),
                        event_type: "generation.retried".to_string(),
                        message: reason.map(str::to_owned),
                        payload: Some(serde_json::json!({
                            "attemptNo": attempt_no,
                            "previousSourceJobId": previous_source_job_id,
                            "previousSourceProvider": previous_source_provider,
                        })),
                        created_at: now_iso(),
                    })
                    .await
                    .ok();
                let outcome = match provider.dispatch(&record, &command, context).await {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        let failed = state
                            .repository
                            .update_provider_state(UpdateGenerationProviderStateParams {
                                id: record.id.clone(),
                                status: Some(GenerationStatus::Failed.to_string()),
                                error_code: Some(error.platform_code().to_string()),
                                error_message: Some(error.to_string()),
                                ..Default::default()
                            })
                            .await
                            .ok()
                            .flatten();
                        fail_current_attempt(
                            state,
                            &record.id,
                            &error.platform_code().to_string(),
                            &error.to_string(),
                        )
                        .await;
                        if let (Some(key), Some(failed)) = (key, failed.as_ref()) {
                            let _ =
                                remember_action(state, &scope, Some(key), "retry", failed).await;
                        }
                        return Err(error);
                    }
                };
                let final_record =
                    match persist_outcome(state, outcome, GenerationUsageSource::Dispatch).await {
                        Ok(record) => record,
                        Err(error) => {
                            abandon_action(state, &scope, key, "retry").await;
                            return Err(error);
                        }
                    };
                deliver_results_to_drive(state, context, &final_record).await;
                Self::auto_save_results(state, context, &final_record).await;
                remember_action(state, &scope, key, "retry", &final_record).await?;
                Ok(final_record)
            }
            Ok(None) => {
                abandon_action(state, &scope, key, "retry").await;
                Err(GenerationsError::Conflict(
                    "the generation is no longer retryable".to_string(),
                ))
            }
            Err(error) => {
                abandon_action(state, &scope, key, "retry").await;
                Err(error)
            }
        }
    }

    /// Set the favorite flag on a generation owned by the authenticated user.
    pub async fn favorite_generation(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        id: &str,
        request: &FavoriteGenerationRequest,
    ) -> Result<GenerationRecord, GenerationsError> {
        Self::favorite_generation_for_key(state, context, id, request, None).await
    }

    /// List the dispatch attempts of a generation owned by the caller.
    ///
    /// Each attempt records the vendor, requested model, vendor task id,
    /// status, error and result count its dispatch produced, so a result can
    /// be traced back to the exact upstream job that generated it even after
    /// a retry replaced the current attempt.
    pub async fn list_generation_attempts(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        id: &str,
    ) -> Result<Vec<GenerationAttempt>, GenerationsError> {
        let scope = owner_scope(context);
        state
            .repository
            .get_for_owner(&scope, id)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(id.to_string()))?;
        state.repository.list_attempts(&scope, id).await
    }

    /// Favorite/unfavorite with the protocol idempotency key.
    pub async fn favorite_generation_for_key(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        id: &str,
        request: &FavoriteGenerationRequest,
        key: Option<&str>,
    ) -> Result<GenerationRecord, GenerationsError> {
        let scope = owner_scope(context);
        state
            .repository
            .get_for_owner(&scope, id)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(id.to_string()))?;
        let key = normalize_action_key(key)?;
        if let Some(key) = key {
            let fingerprint = action_fingerprint(&serde_json::json!({
                "operation": "favorite", "generationId": id, "favorite": request.favorite
            }))?;
            if let Some(value) =
                claim_action(state, &scope, Some(key), "favorite", id, &fingerprint).await?
            {
                return decode_action_replay(value, "favorite");
            }
        }
        match state
            .repository
            .set_favorite(&scope, id, request.favorite)
            .await
        {
            Ok(Some(record)) => {
                remember_action(state, &scope, key, "favorite", &record).await?;
                Ok(record)
            }
            Ok(None) => {
                abandon_action(state, &scope, key, "favorite").await;
                Err(GenerationsError::NotFound(id.to_string()))
            }
            Err(error) => {
                abandon_action(state, &scope, key, "favorite").await;
                Err(error)
            }
        }
    }

    // -- Asset integration --------------------------------------------------

    /// Save a generation result to the asset catalog.
    ///
    /// Both the generation record and the result are resolved inside the
    /// caller's owner scope before the asset port runs, so another account's
    /// media can never be saved into this account's catalog.
    pub async fn save_to_assets(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        generation_id: &str,
        result_id: &str,
        request: &SaveGenerationResultToAssetsRequest,
    ) -> Result<GenerationResult, GenerationsError> {
        Self::save_to_assets_for_key(state, context, generation_id, result_id, request, None).await
    }

    /// Save a result to assets with the protocol idempotency key.
    pub async fn save_to_assets_for_key(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        generation_id: &str,
        result_id: &str,
        request: &SaveGenerationResultToAssetsRequest,
        key: Option<&str>,
    ) -> Result<GenerationResult, GenerationsError> {
        let scope = owner_scope(context);
        let generation = state
            .repository
            .get_for_owner(&scope, generation_id)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(generation_id.to_string()))?;
        let result = state
            .result_repository
            .get(generation_id, result_id)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(result_id.to_string()))?;
        let key = normalize_action_key(key)?;
        if let Some(key) = key {
            let fingerprint = action_fingerprint(&serde_json::json!({
                "operation": "saveToAssets",
                "generationId": generation_id,
                "resultId": result_id,
                "collectionId": request.collection_id,
                "title": request.title,
                "tags": request.tags
            }))?;
            if let Some(value) = claim_action(
                state,
                &scope,
                Some(key),
                "saveToAssets",
                generation_id,
                &fingerprint,
            )
            .await?
            {
                return serde_json::from_value(value).map_err(|error| {
                    GenerationsError::Internal(format!(
                        "stored idempotent saveToAssets response is invalid: {error}"
                    ))
                });
            }
        }
        let saved = match state
            .asset_port
            .save_generation_result(&generation, &result, request, context)
            .await
        {
            Ok(saved) => saved,
            Err(error) => {
                abandon_action(state, &scope, key, "saveToAssets").await;
                return Err(error);
            }
        };
        let updated = match state.result_repository.update(&saved).await {
            Ok(updated) => updated,
            Err(error) => {
                abandon_action(state, &scope, key, "saveToAssets").await;
                return Err(error);
            }
        };
        if let Some(key) = key {
            let value = serde_json::to_value(&updated).map_err(|error| {
                GenerationsError::Internal(format!(
                    "cannot encode idempotent saveToAssets response: {error}"
                ))
            })?;
            state
                .repository
                .complete_action(&scope, key, "saveToAssets", &value)
                .await?;
        }
        Ok(updated)
    }

    // -- Auto-save ---------------------------------------------------------

    /// Conditionally auto-save all results for a completed generation.
    ///
    /// Called by the job dispatch layer when a generation reaches `succeeded`
    /// status and `auto_save_to_assets` is enabled in configuration. The
    /// deployment switch only permits auto-save; the per-generation storage
    /// policy resolved at creation must also opt in (`to_drive`), which the
    /// storage center grants to callers that purchased the storage capability
    /// and enabled auto-save. Without that policy the generation keeps the
    /// provider URL only and the user saves results by hand. Failures are
    /// traced but do not propagate as errors.
    /// The authenticated caller's automatic Drive sync preference.
    pub async fn get_storage_preference(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
    ) -> Result<GenerationStoragePreference, GenerationsError> {
        let scope = owner_scope(context);
        let auto_save_to_drive = state
            .repository
            .get_auto_save_preference(&scope)
            .await?
            .unwrap_or(false);
        Ok(GenerationStoragePreference {
            auto_save_to_drive,
            updated_at: now_iso(),
        })
    }

    /// Switches automatic Drive sync of generated media on or off for the caller.
    pub async fn set_storage_preference(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        request: &SetStoragePreferenceRequest,
    ) -> Result<GenerationStoragePreference, GenerationsError> {
        let scope = owner_scope(context);
        state
            .repository
            .set_auto_save_preference(&scope, request.auto_save_to_drive)
            .await?;
        Ok(GenerationStoragePreference {
            auto_save_to_drive: request.auto_save_to_drive,
            updated_at: now_iso(),
        })
    }

    pub async fn auto_save_results(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        generation: &GenerationRecord,
    ) {
        if !state.config.auto_save_to_assets {
            return;
        }

        if generation.status != GenerationStatus::Succeeded {
            return;
        }

        let delivery = match state.repository.get_delivery_snapshot(&generation.id).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::warn!(
                    generation_id = %generation.id,
                    error = %error,
                    "auto-save: failed to read the delivery snapshot"
                );
                None
            }
        };
        if !delivery.is_some_and(|snapshot| snapshot.delivery_mode.copies_to_drive()) {
            // Default: nothing is copied automatically (provider URL only).
            return;
        }

        let params = ListResultsParams {
            generation_id: generation.id.clone(),
            cursor: None,
            page_size: Some(100),
        };

        let (results, _, _) = match state.result_repository.list(params).await {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(
                    generation_id = %generation.id,
                    error = %error,
                    "auto-save: failed to list results"
                );
                return;
            }
        };

        let request = SaveGenerationResultToAssetsRequest {
            tenant_id: generation.tenant_id.clone(),
            collection_id: state.config.default_asset_project_id.clone(),
            title: generation.prompt_preview.clone(),
            tags: None,
        };

        for result in &results {
            if result.asset_id.is_some() {
                continue;
            }

            match state
                .asset_port
                .save_generation_result(generation, result, &request, context)
                .await
            {
                Ok(saved) => {
                    if let Err(error) = state.result_repository.update(&saved).await {
                        tracing::warn!(
                            generation_id = %generation.id,
                            result_id = %result.id,
                            error = %error,
                            "auto-save: failed to persist the saved result"
                        );
                    }
                }
                Err(error) => tracing::warn!(
                    generation_id = %generation.id,
                    result_id = %result.id,
                    error = %error,
                    "auto-save: failed to save result"
                ),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// Owner scope of the authenticated request.
///
/// App-surface record reads and actions are limited to this tenant/user pair;
/// a tenant alone is not enough because accounts can share a tenant.
fn owner_scope(context: &GenerationsRequestContext) -> GenerationOwnerScope {
    GenerationOwnerScope {
        tenant_id: context.http.tenant_id.clone(),
        user_id: context.http.user_id.clone(),
        organization_id: context
            .http
            .organization_id
            .clone()
            .or_else(|| Some("0".to_string())),
    }
}

/// Validate and normalize the protocol idempotency key of a management action.
fn normalize_action_key(key: Option<&str>) -> Result<Option<&str>, GenerationsError> {
    match key {
        None => Ok(None),
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 128 {
                Err(GenerationsError::InvalidInput(
                    "idempotencyKey must contain 1 to 128 characters".to_string(),
                ))
            } else {
                Ok(Some(trimmed))
            }
        }
    }
}

/// Stable fingerprint of one management request's semantic inputs.
fn action_fingerprint(value: &serde_json::Value) -> Result<String, GenerationsError> {
    serde_json::to_string(value).map_err(|error| {
        GenerationsError::InvalidInput(format!("cannot fingerprint generation action: {error}"))
    })
}

/// Rebuild the original creation command for a retry from its persisted
/// snapshot. Records created before the snapshot carried a prompt fall back
/// to the stored preview.
fn retry_command(
    current: &GenerationRecord,
    context: &GenerationsRequestContext,
    snapshot: Option<serde_json::Value>,
) -> CreateGenerationCommandRequest {
    let snapshot = snapshot.unwrap_or(serde_json::Value::Null);
    CreateGenerationCommandRequest {
        tenant_id: context.http.tenant_id.clone(),
        organization_id: context.http.organization_id.clone(),
        prompt: snapshot
            .get("prompt")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .or_else(|| current.prompt_preview.clone())
            .unwrap_or_default(),
        model: snapshot
            .get("model")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        input_asset_ids: snapshot.get("inputAssetIds").and_then(|values| {
            values.as_array().map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
        }),
        parameters: snapshot
            .get("parameters")
            .filter(|value| !value.is_null())
            .cloned(),
        conversation_id: current.conversation_id.clone(),
    }
}

/// Claim an action key. `None` means the caller may execute the action;
/// `Some(value)` is the stored response to return without executing again.
async fn claim_action(
    state: &GenerationsServiceState,
    scope: &GenerationOwnerScope,
    key: Option<&str>,
    operation: &str,
    generation_id: &str,
    fingerprint: &str,
) -> Result<Option<serde_json::Value>, GenerationsError> {
    let Some(key) = key else {
        return Ok(None);
    };
    match state
        .repository
        .reserve_action(scope, key, operation, generation_id, fingerprint)
        .await?
    {
        ActionReservation::Proceed => Ok(None),
        ActionReservation::Replay(value) => Ok(Some(value)),
        ActionReservation::Conflict => Err(GenerationsError::Conflict(format!(
            "idempotency key was already used for a different {operation} request"
        ))),
    }
}

fn decode_action_replay(
    value: serde_json::Value,
    operation: &str,
) -> Result<GenerationRecord, GenerationsError> {
    serde_json::from_value(value).map_err(|error| {
        GenerationsError::Internal(format!(
            "stored idempotent {operation} response is invalid: {error}"
        ))
    })
}

async fn remember_action(
    state: &GenerationsServiceState,
    scope: &GenerationOwnerScope,
    key: Option<&str>,
    operation: &str,
    record: &GenerationRecord,
) -> Result<(), GenerationsError> {
    let Some(key) = key else {
        return Ok(());
    };
    let value = serde_json::to_value(record).map_err(|error| {
        GenerationsError::Internal(format!(
            "cannot encode idempotent {operation} response: {error}"
        ))
    })?;
    state
        .repository
        .complete_action(scope, key, operation, &value)
        .await
}

async fn abandon_action(
    state: &GenerationsServiceState,
    scope: &GenerationOwnerScope,
    key: Option<&str>,
    operation: &str,
) {
    if let Some(key) = key {
        let _ = state.repository.release_action(scope, key, operation).await;
    }
}

/// Resolve a provider for the given modality and operation type.
fn resolve_provider<'a>(
    state: &'a GenerationsServiceState,
    modality: &GenerationModality,
    operation_type: &str,
) -> Result<&'a dyn GenerationProvider, GenerationsError> {
    for provider in state.providers().iter() {
        if provider.modality() == *modality && provider.operation_types().contains(&operation_type)
        {
            return Ok(provider.as_ref());
        }
    }

    if let Some(fallback) = state.providers().iter().find(|p| p.modality() == *modality) {
        return Ok(fallback.as_ref());
    }

    Err(GenerationsError::Provider(format!(
        "no provider registered for modality={modality}, operation_type={operation_type}"
    )))
}

/// Resolve the provider that can poll `record` (refresh path).
///
/// The two sides of the comparison are not the same kind of value. The
/// registry holds one aggregate adapter per modality and its `vendor()`
/// reports only that modality's *default* vendor (`ModalityDefaultVendors`),
/// while `record.source_provider` holds the vendor that actually served the
/// task, which the adapter writes back after dispatch (see
/// `with_resolved_vendor`). A vendor-keyed lookup therefore misses for every
/// non-default vendor 闁?`nano-banana` images, `kling` video, `elevenlabs`
/// speech, `minimax` music 闁?and polling stops without reporting anything.
///
/// Prefer an exact `(modality, vendor)` match so a registry that ever carries
/// several providers for one modality still routes to the right one, then
/// fall back to the modality's provider the way `resolve_provider` does: that
/// aggregate adapter owns the vendor dispatch internally and reads the vendor
/// back off the record.
fn resolve_polling_provider<'a>(
    state: &'a GenerationsServiceState,
    record: &GenerationRecord,
) -> Option<&'a dyn GenerationProvider> {
    let registered: Vec<&'a dyn GenerationProvider> = state
        .providers()
        .iter()
        .filter(|provider| provider.modality() == record.modality)
        .map(|provider| &**provider)
        .collect();
    if let Some(vendor) = record.source_provider.as_deref() {
        if let Some(exact) = registered
            .iter()
            .copied()
            .find(|provider| provider.vendor() == vendor)
        {
            return Some(exact);
        }
    }
    match registered.as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

/// Begin a traceable dispatch attempt. An attempt-log write failure is traced
/// and never blocks the actual generation dispatch.
async fn begin_generation_attempt(
    state: &GenerationsServiceState,
    generation_id: &str,
    trigger: &str,
    requested_model: Option<&str>,
) -> Option<i32> {
    match state
        .repository
        .begin_attempt(generation_id, trigger, requested_model)
        .await
    {
        Ok(attempt_no) => attempt_no,
        Err(error) => {
            tracing::warn!(
                generation_id = %generation_id,
                error = %error,
                "recording the dispatch attempt failed; continuing"
            );
            None
        }
    }
}

/// Mark the current attempt failed with the provider error (non-fatal write).
async fn fail_current_attempt(
    state: &GenerationsServiceState,
    generation_id: &str,
    error_code: &str,
    error_message: &str,
) {
    let _ = state
        .repository
        .update_current_attempt(
            generation_id,
            UpdateGenerationAttemptParams {
                status: Some(GenerationStatus::Failed.to_string()),
                error_code: Some(error_code.to_owned()),
                error_message: Some(error_message.to_owned()),
                ..Default::default()
            },
        )
        .await;
}

/// Persist a provider outcome: results, timeline events, record state, usage.
///
/// Usage recording failures are traced and never fail the generation.
pub async fn persist_outcome(
    state: &GenerationsServiceState,
    outcome: GenerationDispatchOutcome,
    source: GenerationUsageSource,
) -> Result<GenerationRecord, GenerationsError> {
    let generation_id = outcome.record.id.clone();
    let tenant_id = outcome.record.tenant_id.clone();
    let user_id = outcome.record.user_id.clone();
    let modality = outcome.record.modality.to_string();
    let operation_type = outcome.record.operation_type.clone();
    // A settled outcome replaces the generation's result set: a concurrent
    // poll or a retry must never accumulate duplicate or stale media for the
    // same record. Pending outcomes carry no results and leave existing rows
    // (and the count) untouched.
    let outcome_status = outcome.record.status.clone();
    let mut results = outcome.results;
    // Expiry management: the storage-center snapshot resolved at creation
    // carries the vendor asset TTL. Stamp the vendor URL expiry
    // (finished_at + TTL) onto every result's media snapshot before the result
    // set is replaced, so readers can warn before the URL stops working.
    let delivery_snapshot = match state.repository.get_delivery_snapshot(&generation_id).await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            tracing::warn!(
                generation_id = %generation_id,
                error = %error,
                "delivery snapshot read failed"
            );
            None
        }
    };
    let finished_at_epoch_ms = current_epoch_ms();
    let assets_expires_at = delivery_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.assets_expires_at_epoch_ms(finished_at_epoch_ms))
        .and_then(epoch_ms_to_rfc3339);
    if let Some(expires_at) = assets_expires_at {
        for result in &mut results {
            if let Some(media) = result.resource_snapshot.as_mut() {
                if media.expires_at.is_none() {
                    media.expires_at = Some(expires_at.clone());
                }
            }
        }
    }
    let has_results = !results.is_empty();
    let result_count = has_results.then(|| results.len() as i32);

    if has_results {
        state
            .result_repository
            .replace_for_generation(&generation_id, &results)
            .await?;
    }
    for event in &outcome.timeline_events {
        state.timeline_repository.append(event).await.ok();
    }

    // A vendor-terminal failure carries its detail on the provider_failed
    // timeline event; mirror it onto the record and the attempt so the error
    // is visible on the generation itself, and clear stale errors on success.
    let provider_failure = outcome
        .timeline_events
        .iter()
        .rev()
        .find(|event| event.event_type == "generation.provider_failed")
        .and_then(|event| event.message.clone())
        .filter(|message| !message.trim().is_empty());
    let failed = outcome.record.status == GenerationStatus::Failed;
    let error_code = failed.then(|| "50201".to_string());
    let error_message = if failed { provider_failure } else { None };
    let clear_error = outcome.record.status == GenerationStatus::Succeeded;

    let attempt_provider = outcome.record.source_provider.clone();
    let attempt_job = outcome.record.source_job_id.clone();
    let attempt_status = Some(outcome.record.status.to_string());
    let updated = state
        .repository
        .update_provider_state(UpdateGenerationProviderStateParams {
            id: generation_id.clone(),
            status: attempt_status.clone(),
            source_job_id: attempt_job.clone(),
            source_provider: attempt_provider.clone(),
            result_count,
            error_code: error_code.clone(),
            error_message: error_message.clone(),
            clear_error,
            ..Default::default()
        })
        .await?
        .unwrap_or(outcome.record);
    let _ = state
        .repository
        .update_current_attempt(
            &generation_id,
            UpdateGenerationAttemptParams {
                source_provider: attempt_provider,
                source_job_id: attempt_job,
                status: attempt_status,
                result_count,
                error_code,
                error_message,
                clear_error,
                ..Default::default()
            },
        )
        .await;

    if let Some(mut snapshot) = delivery_snapshot {
        match outcome_status {
            GenerationStatus::Succeeded if has_results => {
                let remote_url = results.iter().find_map(|result| {
                    result.resource_snapshot.as_ref().and_then(|media| {
                        media
                            .url
                            .clone()
                            .or_else(|| media.public_url.clone())
                            .or_else(|| media.uri.clone())
                    })
                });
                snapshot.complete_delivery(finished_at_epoch_ms, remote_url);
                if let Err(error) = state.repository.save_delivery_snapshot(&snapshot).await {
                    tracing::warn!(
                        generation_id = %generation_id,
                        error = %error,
                        "delivery snapshot completion persist failed"
                    );
                }
            }
            GenerationStatus::Failed | GenerationStatus::Canceled => {
                // A terminal failure never reaches a delivery executor: the
                // snapshot must not stay `pending` forever.
                snapshot.delivery_state = if snapshot.delivery_mode.copies_to_drive() {
                    GenerationDeliveryState::Failed
                } else {
                    GenerationDeliveryState::Skipped
                };
                if let Err(error) = state.repository.save_delivery_snapshot(&snapshot).await {
                    tracing::warn!(
                        generation_id = %generation_id,
                        error = %error,
                        "delivery snapshot failure persist failed"
                    );
                }
            }
            _ => {}
        }
    }

    if let Some(usage) = outcome.usage {
        record_usage(
            state,
            GenerationUsageFact {
                generation_id,
                tenant_id,
                user_id,
                modality,
                operation_type,
                source,
                usage,
            },
        )
        .await;
    }

    Ok(updated)
}

/// Record a metering fact through the usage port; failures never propagate.
async fn record_usage(state: &GenerationsServiceState, fact: GenerationUsageFact) {
    if fact.usage.is_empty() {
        return;
    }
    if let Err(error) = state.usage_port.record_usage(&fact).await {
        tracing::warn!(
            generation_id = %fact.generation_id,
            vendor = %fact.usage.vendor,
            error = %error,
            "generation usage recording failed"
        );
    }
}

/// Refresh a non-terminal generation against its dispatching provider.
///
/// Returns the refreshed record, or the stored record unchanged when there is
/// nothing to apply: a terminal status, no provider able to poll the modality,
/// a vendor that reports no update yet, or a failed persist.
///
/// `None` means "no such generation" to the callers 闁?`get_generation` turns
/// it into a 404 闁?so "nothing to do yet" must hand the stored record back.
/// Returning `None` for an empty or failed poll reported a live, successfully
/// created task as missing on the next read.
pub async fn refresh_pending_generation(
    state: &GenerationsServiceState,
    context: &GenerationsRequestContext,
    record: GenerationRecord,
) -> Option<GenerationRecord> {
    if matches!(
        record.status,
        GenerationStatus::Succeeded | GenerationStatus::Failed | GenerationStatus::Canceled
    ) {
        return Some(record);
    }
    let Some(provider) = resolve_polling_provider(state, &record) else {
        tracing::debug!(
            generation_id = %record.id,
            modality = %record.modality,
            vendor = record.source_provider.as_deref().unwrap_or("<unset>"),
            "no provider can poll this generation; keeping the stored record"
        );
        return Some(record);
    };
    let Some(outcome) = provider.retrieve(&record, context).await.ok().flatten() else {
        // The vendor has no update yet, or the poll itself failed. Keep the
        // stored record; the next read polls again.
        return Some(record);
    };
    match persist_outcome(state, outcome, GenerationUsageSource::Retrieve).await {
        Ok(refreshed) => {
            deliver_results_to_drive(state, context, &refreshed).await;
            GenerationsService::auto_save_results(state, context, &refreshed).await;
            Some(refreshed)
        }
        Err(error) => {
            tracing::warn!(
                generation_id = %record.id,
                error = %error,
                "persisting the refreshed generation failed; keeping the stored record"
            );
            Some(record)
        }
    }
}

/// Rejects creation parameters that are structurally invalid for every
/// vendor, before a record is created or a provider is contacted.
///
/// Only clearly-impossible shapes are rejected here (negative counts and
/// durations, out-of-range multipliers, malformed ratio patterns); vendor
/// specific ranges stay with the vendor adapters, whose honest provider
/// errors surface as `generations_tool_failed` results.
fn validate_creation_parameters(
    parameters: &Option<serde_json::Value>,
) -> Result<(), GenerationsError> {
    use serde_json::Value;
    let Some(params) = parameters.as_ref().and_then(serde_json::Value::as_object) else {
        return Ok(());
    };
    let config = params
        .get("generationConfig")
        .or_else(|| params.get("generation_config"))
        .and_then(Value::as_object);
    let invalid = |what: &str| GenerationsError::InvalidInput(what.to_string());

    // Both sources are probed in the same order the vendor adapters extract
    // with (`parameters` first, then `generationConfig`), so relocating a
    // value between the two layers cannot bypass the bounds below.
    let number_from = |keys: &[&str]| -> Option<f64> {
        let sources: [Option<&serde_json::Map<String, Value>>; 2] = [Some(params), config];
        for source in sources.into_iter().flatten() {
            for key in keys {
                if let Some(value) = source.get(*key).and_then(Value::as_f64) {
                    return Some(value);
                }
            }
        }
        None
    };
    let string_from = |keys: &[&str]| -> Option<&str> {
        let sources: [Option<&serde_json::Map<String, Value>>; 2] = [Some(params), config];
        for source in sources.into_iter().flatten() {
            for key in keys {
                if let Some(value) = source.get(*key).and_then(Value::as_str) {
                    return Some(value);
                }
            }
        }
        None
    };

    if let Some(count) = number_from(&["imageCount", "image_count", "n"]) {
        if count.fract() != 0.0 || !(1.0..=20.0).contains(&count) {
            return Err(invalid("imageCount must be an integer between 1 and 20"));
        }
    }
    if let Some(duration) = number_from(&["durationSeconds", "duration_seconds", "duration"]) {
        if !(0.0..=3600.0).contains(&duration) || duration == 0.0 {
            return Err(invalid(
                "durationSeconds must be greater than 0 and at most 3600",
            ));
        }
    }
    if let Some(size) = string_from(&["size", "imageSize"])
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let ok = {
            let parts: Vec<&str> = size.split('x').collect();
            parts.len() == 2
                && parts.iter().all(|part| {
                    part.parse::<u32>()
                        .is_ok_and(|dimension| (1..=8192).contains(&dimension))
                })
        };
        if !ok {
            return Err(invalid(
                "size must look like `1024x1024` with sides between 1 and 8192",
            ));
        }
    }
    if let Some(ratio) = string_from(&["aspectRatio", "aspect_ratio"]) {
        let ok = {
            let parts: Vec<&str> = ratio.split(':').collect();
            parts.len() == 2
                && parts
                    .iter()
                    .all(|part| !part.trim().is_empty() && part.trim().parse::<u32>().is_ok())
        };
        if !ok {
            return Err(invalid(
                "aspectRatio must look like `16:9` (positive integers)",
            ));
        }
    }
    // Reference entries must carry a locator the vendor can actually fetch:
    // the adapters forward the resolved string verbatim as the upstream URL,
    // and an assetId-only entry would reach the vendor as an unfetchable bare
    // id. Server-side asset resolution does not exist yet, so refuse honestly
    // here (before the record is created) instead of at the provider.
    for (list_key, label, locator_keys) in [
        ("referenceImages", "reference image", ["url", "publicUrl"]),
        ("reference_images", "reference image", ["url", "publicUrl"]),
        ("referenceAssets", "reference asset", ["url", "publicUrl"]),
        ("reference_assets", "reference asset", ["url", "publicUrl"]),
        ("referenceVideos", "reference video", ["url", "videoUrl"]),
        ("reference_videos", "reference video", ["url", "videoUrl"]),
    ] {
        let Some(entries) = params.get(list_key).and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            let usable = entry.as_object().is_some_and(|record| {
                locator_keys.iter().any(|key| {
                    record
                        .get(*key)
                        .and_then(Value::as_str)
                        .map(|value| {
                            let value = value.trim();
                            // Vendors need a public HTTP(S) URL. Private
                            // drive:// references and bare locators cannot be
                            // fetched, and no server-side resolution exists.
                            value.starts_with("https://") || value.starts_with("http://")
                        })
                        .unwrap_or(false)
                })
            });
            if !usable {
                return Err(invalid(&format!(
                    "{label} references must carry a public HTTP(S) url; asset ids are not resolved server-side yet"
                )));
            }
        }
    }
    if let Some(mask) = string_from(&["mask", "maskUrl", "mask_url", "maskImage", "mask_image"]) {
        let mask = mask.trim();
        if !(mask.starts_with("https://") || mask.starts_with("http://")) {
            return Err(invalid(
                "mask must be a public HTTP(S) URL; the editable region needs a fetchable mask",
            ));
        }
    }
    if let Some(audio_url) = string_from(&["audioUrl", "audio_url", "audio"]) {
        let audio_url = audio_url.trim();
        if !(audio_url.starts_with("https://") || audio_url.starts_with("http://")) {
            return Err(invalid("audioUrl must be an accessible HTTP(S) URL"));
        }
    }
    if let Some(ratio) = string_from(&["aspectRatio", "aspect_ratio"]) {
        if ratio
            .trim()
            .split(':')
            .any(|part| part.trim().parse::<u32>().ok() == Some(0))
        {
            return Err(invalid("aspectRatio sides must be positive"));
        }
    }
    if let Some(speed) = number_from(&["speed"]) {
        if !(0.1..=10.0).contains(&speed) {
            return Err(invalid("speed must be between 0.1 and 10"));
        }
    }
    for field in ["stability", "similarity", "style"] {
        if let Some(value) = number_from(&[field]) {
            if !(0.0..=1.0).contains(&value) {
                return Err(invalid(&format!("{field} must be between 0 and 1")));
            }
        }
    }
    if let Some(seed) = number_from(&["seed"]) {
        if seed < 0.0 || seed.fract() != 0.0 {
            return Err(invalid("seed must be a non-negative integer"));
        }
    }
    if let Some(cfg) = number_from(&["cfgScale", "cfg_scale", "promptInfluence"]) {
        if !(0.0..=10.0).contains(&cfg) {
            return Err(invalid("cfgScale must be between 0 and 10"));
        }
    }
    Ok(())
}

/// Validate operation-specific source inputs before reserving a paid job.
pub(super) fn validate_operation_inputs(
    _modality: GenerationModality,
    operation_type: &str,
    command: &CreateGenerationCommandRequest,
) -> Result<(), GenerationsError> {
    use serde_json::Value;
    let params = command.parameters.as_ref().and_then(Value::as_object);
    let text = |keys: &[&str]| {
        params
            .and_then(|values| {
                keys.iter()
                    .find_map(|key| values.get(*key).and_then(Value::as_str))
            })
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    let references = |keys: &[&str]| -> bool {
        params
            .and_then(|values| keys.iter().find_map(|key| values.get(*key)))
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty())
    };
    let tagged_asset = |roles: &[&str]| -> bool {
        params
            .and_then(|values| {
                values
                    .get("referenceAssets")
                    .or_else(|| values.get("reference_assets"))
            })
            .and_then(Value::as_array)
            .is_some_and(|entries| {
                entries.iter().any(|entry| {
                    entry
                        .get("role")
                        .and_then(Value::as_str)
                        .map(|role| role.trim().to_ascii_lowercase().replace(['-', ' '], "_"))
                        .is_some_and(|role| roles.contains(&role.as_str()))
                })
            })
    };
    let field_present = |keys: &[&str]| -> bool {
        params.is_some_and(|values| {
            keys.iter()
                .any(|key| values.get(*key).is_some_and(|value| !value.is_null()))
        })
    };
    let has_reference_image = references(&["referenceImages", "reference_images"])
        || tagged_asset(&["first_frame", "start_frame"]);
    let has_reference_video =
        references(&["referenceVideos", "reference_videos"]) || tagged_asset(&["video"]);
    if tagged_asset(&["last_frame"]) && !has_reference_image {
        return Err(GenerationsError::InvalidInput(
            "a last_frame reference asset requires a first_frame reference".to_string(),
        ));
    }
    let has_prompt = !command.prompt.trim().is_empty();
    let require_prompt = |message: &str| -> Result<(), GenerationsError> {
        if has_prompt {
            Ok(())
        } else {
            Err(GenerationsError::InvalidInput(message.to_string()))
        }
    };
    let public_audio = |url: Option<&str>| -> Result<(), GenerationsError> {
        if url.is_some_and(|value| value.starts_with("https://") || value.starts_with("http://")) {
            Ok(())
        } else {
            Err(GenerationsError::InvalidInput(
                "audioUrl must be an accessible HTTP(S) URL".to_string(),
            ))
        }
    };
    match operation_type {
        "transcription" | "translation" => {
            public_audio(text(&["audioUrl", "audio_url"]))?;
        }
        "image_edit" => {
            require_prompt("image edit requires a prompt")?;
            if !references(&["referenceImages", "reference_images"]) {
                return Err(GenerationsError::InvalidInput(
                    "image edit requires a reference image".to_string(),
                ));
            }
            if field_present(&["style", "imageStyle", "image_style"])
                || field_present(&["watermark"])
            {
                return Err(GenerationsError::InvalidInput(
                    "style and watermark are supported for text_to_image only".to_string(),
                ));
            }
        }
        "text_to_image" => {
            if field_present(&["mask", "maskUrl", "mask_url", "maskImage", "mask_image"])
                || field_present(&["inputFidelity", "input_fidelity"])
            {
                return Err(GenerationsError::InvalidInput(
                    "mask and inputFidelity are supported for image_edit only".to_string(),
                ));
            }
        }
        "image_to_video" => {
            require_prompt("image-to-video requires a prompt")?;
            if !has_reference_image {
                return Err(GenerationsError::InvalidInput(
                    "image_to_video requires a reference image".to_string(),
                ));
            }
        }
        "video_extend" => {
            require_prompt("video extend requires a prompt")?;
            if !has_reference_video && !references(&["videoUrls", "drivingVideos"]) {
                return Err(GenerationsError::InvalidInput(
                    "video_extend requires a source video reference".to_string(),
                ));
            }
        }
        "avatar_video" => {
            let audio = text(&["audioUrl", "audio_url", "audio"]);
            if has_prompt && audio.is_some() {
                return Err(GenerationsError::InvalidInput(
                    "avatar accepts exactly one driver: prompt or audioUrl, not both".to_string(),
                ));
            }
            if !has_prompt && audio.is_none() {
                return Err(GenerationsError::InvalidInput(
                    "prompt or driving audio is required".to_string(),
                ));
            }
            if audio.is_some() {
                public_audio(audio)?;
            }
            if !has_reference_image {
                return Err(GenerationsError::InvalidInput(
                    "avatar requires a portrait reference".to_string(),
                ));
            }
        }
        "motion_mimicry" => {
            if !has_reference_image {
                return Err(GenerationsError::InvalidInput(
                    "motion mimicry requires a character reference image".to_string(),
                ));
            }
            if !has_reference_video {
                return Err(GenerationsError::InvalidInput(
                    "motion mimicry requires a reference video".to_string(),
                ));
            }
        }
        "lyrics_to_music" => {
            if text(&["lyrics"]).is_none() && !has_prompt {
                return Err(GenerationsError::InvalidInput(
                    "lyrics or prompt is required".to_string(),
                ));
            }
        }
        _ => {
            require_prompt("prompt is required")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod validation_tests {
    use super::*;
    use serde_json::json;

    fn validate(parameters: serde_json::Value) -> Result<(), GenerationsError> {
        validate_creation_parameters(&Some(parameters))
    }

    #[test]
    fn well_formed_parameters_pass() {
        assert!(validate(json!({
            "vendor": "kling",
            "generationConfig": { "durationSeconds": 5, "aspectRatio": "16:9", "imageCount": 2 },
            "seed": 42,
            "cfgScale": 0.8,
        }))
        .is_ok());
        assert!(validate(json!({ "speed": 1.2, "voice": "alloy" })).is_ok());
        assert!(validate(serde_json::Value::Null).is_ok());
    }

    #[test]
    fn impossible_counts_durations_and_ratios_fail() {
        assert!(validate(json!({ "generationConfig": { "imageCount": -3 } })).is_err());
        assert!(validate(json!({ "generationConfig": { "imageCount": 500 } })).is_err());
        assert!(validate(json!({ "generationConfig": { "durationSeconds": -60 } })).is_err());
        assert!(validate(json!({ "generationConfig": { "durationSeconds": 99999 } })).is_err());
        assert!(validate(json!({ "generationConfig": { "aspectRatio": "not-a-ratio" } })).is_err());
    }

    #[test]
    fn out_of_bounds_image_size_fails() {
        assert!(validate(json!({ "size": "999999x1" })).is_err());
        assert!(validate(json!({ "size": "0x0" })).is_err());
        assert!(validate(json!({ "size": "1024x1024" })).is_ok());
    }

    #[test]
    fn image_mask_must_be_a_public_http_url() {
        assert!(validate(json!({ "mask": "https://cdn.example/mask.png" })).is_ok());
        assert!(validate(json!({ "maskUrl": "http://cdn.example/mask.png" })).is_ok());
        assert!(validate(json!({ "mask": "asset.1" })).is_err());
        assert!(validate(json!({ "mask": "drive://mask" })).is_err());
    }

    #[test]
    fn audio_url_must_be_a_public_http_url() {
        assert!(validate(json!({ "audioUrl": "https://cdn.example/audio.mp3" })).is_ok());
        assert!(validate(json!({ "audio_url": "http://cdn.example/audio.mp3" })).is_ok());
        assert!(validate(json!({ "audioUrl": "asset.1" })).is_err());
        assert!(validate(json!({ "audio": "drive://audio" })).is_err());
    }

    #[test]
    fn misplaced_out_of_bounds_values_fail_in_either_source() {
        // The vendor adapters extract counts, sizes, ratios, and durations
        // from both the top-level parameters and the nested generationConfig;
        // the bounds must hold wherever the caller places the value.
        assert!(validate(json!({ "imageCount": 500 })).is_err());
        assert!(validate(json!({ "n": 500 })).is_err());
        assert!(validate(json!({ "durationSeconds": -60 })).is_err());
        assert!(validate(json!({ "aspectRatio": "not-a-ratio" })).is_err());
        assert!(validate(json!({ "generationConfig": { "size": "999999x1" } })).is_err());
        assert!(validate(json!({ "generationConfig": { "size": "0x0" } })).is_err());
        assert!(validate(json!({ "generationConfig": { "aspectRatio": "16..9" } })).is_err());
        assert!(validate(json!({ "generationConfig": { "imageCount": 2.5 } })).is_err());
        assert!(validate(json!({ "generationConfig": { "size": "1024x1024" } })).is_ok());
    }

    #[test]
    fn out_of_range_multipliers_fail() {
        assert!(validate(json!({ "speed": 100 })).is_err());
        assert!(validate(json!({ "seed": -1 })).is_err());
        assert!(validate(json!({ "cfgScale": 99 })).is_err());
        assert!(validate(json!({ "stability": 1.1 })).is_err());
        assert!(validate(json!({ "similarity": -0.1 })).is_err());
        assert!(validate(json!({ "style": 1.0 })).is_ok());
    }

    #[test]
    fn reference_entries_without_a_fetchable_url_fail() {
        // The adapters forward the resolved locator verbatim as the upstream
        // URL, so an assetId-only entry or a private drive:// reference would
        // reach the vendor unfetchable. Both must fail locally.
        assert!(validate(json!({
            "referenceImages": [{ "assetId": "asset.1" }]
        }))
        .is_err());
        assert!(validate(json!({
            "referenceImages": [{ "url": "drive://spaces/s1/nodes/n1" }]
        }))
        .is_err());
        assert!(validate(json!({
            "referenceImages": [{ "url": "not-a-url" }]
        }))
        .is_err());
        assert!(validate(json!({
            "referenceVideos": [{ "videoUrl": "" }]
        }))
        .is_err());
        assert!(
            validate(json!({
                "referenceImages": ["https://cdn.example/ref.png"]
            }))
            .is_err(),
            "plain-string entries are not object locators either"
        );

        assert!(validate(json!({
            "referenceImages": [{ "url": "https://cdn.example/ref.png", "assetId": "asset.1" }]
        }))
        .is_ok());
        assert!(validate(json!({
            "referenceVideos": [{ "videoUrl": "https://cdn.example/drive.mp4" }]
        }))
        .is_ok());
        assert!(validate(json!({
            "referenceImages": [{ "publicUrl": "https://cdn.example/ref.png" }]
        }))
        .is_ok());
    }
}

/// Truncate a prompt to the persisted preview length.
fn truncate_preview(prompt: &str) -> String {
    prompt.chars().take(PROMPT_PREVIEW_MAX_CHARS).collect()
}

/// Build the persisted parameter snapshot for a generation command.
fn command_metadata(command: &CreateGenerationCommandRequest) -> serde_json::Value {
    serde_json::json!({
        // Stored only for an owned retry re-dispatch; never returned by the
        // record API. Without the original prompt a retry cannot reproduce the
        // paid command faithfully.
        "prompt": command.prompt,
        "model": command.model,
        "parameters": command.parameters,
        "inputAssetIds": command.input_asset_ids,
    })
}

/// Current UTC timestamp in RFC 3339 format.
fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Current UTC epoch milliseconds (expiry arithmetic).
fn current_epoch_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Format an epoch-millisecond instant as RFC 3339.
fn epoch_ms_to_rfc3339(epoch_ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(epoch_ms).map(|value| value.to_rfc3339())
}

/// Delivery media kind for a generation modality (the storage-center resolve
/// contract accepts `all` / `image` / `video` / `audio`).
fn delivery_media_kind(modality: &GenerationModality) -> &'static str {
    match modality {
        GenerationModality::Image => "image",
        GenerationModality::Video => "video",
        GenerationModality::Music
        | GenerationModality::Audio
        | GenerationModality::Sfx
        | GenerationModality::Voice => "audio",
    }
}

/// Resolve the storage-center delivery policy for a freshly created
/// generation and persist it. Any resolver or persistence failure falls back
/// to the cost-saving `remote_only` default and never fails the generation.
async fn resolve_delivery_snapshot(
    state: &GenerationsServiceState,
    context: &GenerationsRequestContext,
    record: &GenerationRecord,
    modality: &GenerationModality,
) {
    let request = GenerationDeliveryResolveRequest {
        generation_id: record.id.clone(),
        tenant_id: record.tenant_id.clone(),
        organization_id: record
            .organization_id
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "0".to_string()),
        user_id: record.user_id.clone(),
        media_kind: delivery_media_kind(modality).to_string(),
        vendor_code: record.source_provider.clone(),
    };
    let fallback = GenerationDeliverySnapshot::remote_only_default(
        request.generation_id.clone(),
        request.tenant_id.clone(),
        request.organization_id.clone(),
        request.user_id.clone(),
        request.media_kind.clone(),
        request.vendor_code.clone(),
    );
    let resolver = state
        .delivery_resolver
        .bind_caller(context.caller())
        .unwrap_or_else(|| state.delivery_resolver.clone());
    let mut snapshot = match resolver.resolve(request).await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            tracing::warn!(
                generation_id = %record.id,
                error = %error,
                "delivery policy resolve failed; keeping the remote-only default"
            );
            fallback
        }
    };
    // The caller's own auto-save switch can only narrow a `to_drive` policy:
    // an explicit "off" keeps generated media remote (provider URL + expiry)
    // even when a broader tenant/organization policy allows Drive copies.
    if snapshot.delivery_mode.copies_to_drive() {
        match state
            .repository
            .get_auto_save_preference(&owner_scope(context))
            .await
        {
            Ok(Some(false)) => {
                snapshot.delivery_mode = GenerationDeliveryMode::RemoteOnly;
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(
                    generation_id = %record.id,
                    error = %error,
                    "auto-save preference read failed; following the resolved policy"
                );
            }
        }
    }
    if let Err(error) = state.repository.save_delivery_snapshot(&snapshot).await {
        tracing::warn!(
            generation_id = %record.id,
            error = %error,
            "delivery snapshot persist failed"
        );
    }
}

/// Copy a `to_drive` generation's results into SDKWork Drive through the
/// injected delivery executor and persist the returned Drive identity.
///
/// Runs after a generation settles as succeeded. A `remote_only` policy, an
/// already-imported snapshot or a generation without results is a no-op. The
/// delivery is marked imported only when every result was copied; a failure
/// keeps the provider URL on the results and marks the delivery failed.
async fn deliver_results_to_drive(
    state: &GenerationsServiceState,
    context: &GenerationsRequestContext,
    generation: &GenerationRecord,
) {
    if generation.status != GenerationStatus::Succeeded {
        return;
    }
    let snapshot = match state.repository.get_delivery_snapshot(&generation.id).await {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(
                generation_id = %generation.id,
                error = %error,
                "drive delivery: snapshot read failed"
            );
            return;
        }
    };
    if !snapshot.delivery_mode.copies_to_drive()
        || snapshot.delivery_state == GenerationDeliveryState::Imported
    {
        return;
    }
    let results = match state
        .result_repository
        .list(ListResultsParams {
            generation_id: generation.id.clone(),
            cursor: None,
            page_size: Some(100),
        })
        .await
    {
        Ok((results, _, _)) => results,
        Err(error) => {
            tracing::warn!(
                generation_id = %generation.id,
                error = %error,
                "drive delivery: result list failed"
            );
            return;
        }
    };
    if results.is_empty() {
        return;
    }
    let mut next = snapshot.clone();
    match state
        .drive_delivery_port
        .deliver(&snapshot, &results, context)
        .await
    {
        Ok(outcome) => {
            let GenerationDriveDeliveryOutcome {
                results: mut delivered_results,
                imported_count,
                failed_count,
            } = outcome;
            if imported_count > 0 {
                for result in delivered_results.iter_mut() {
                    let imported = result
                        .drive_node_id
                        .as_deref()
                        .is_some_and(|value| !value.trim().is_empty());
                    if imported {
                        // Once the media lives in Drive the expiring provider
                        // URL is no longer the durable location: drop its expiry
                        // so readers do not warn about a link that is irrelevant.
                        if let Some(media) = result.resource_snapshot.as_mut() {
                            media.expires_at = None;
                        }
                    }
                }
                if let Err(error) = state
                    .result_repository
                    .replace_for_generation(&generation.id, &delivered_results)
                    .await
                {
                    tracing::warn!(
                        generation_id = %generation.id,
                        error = %error,
                        "drive delivery: result identity persist failed"
                    );
                    next.delivery_state = GenerationDeliveryState::Failed;
                } else {
                    next.delivery_state = if failed_count == 0 {
                        GenerationDeliveryState::Imported
                    } else {
                        GenerationDeliveryState::Failed
                    };
                }
            } else {
                next.delivery_state = GenerationDeliveryState::Failed;
            }
            if let Err(error) = state.repository.save_delivery_snapshot(&next).await {
                tracing::warn!(
                    generation_id = %generation.id,
                    error = %error,
                    "drive delivery: state persist failed"
                );
            }
            tracing::info!(
                generation_id = %generation.id,
                imported = imported_count,
                failed = failed_count,
                "drive delivery settled"
            );
        }
        Err(error) => {
            next.delivery_state = GenerationDeliveryState::Failed;
            if let Err(save_error) = state.repository.save_delivery_snapshot(&next).await {
                tracing::warn!(
                    generation_id = %generation.id,
                    error = %save_error,
                    "drive delivery: failed state persist failed"
                );
            }
            tracing::warn!(
                generation_id = %generation.id,
                error = %error,
                "drive delivery failed; results keep the provider URL"
            );
        }
    }
}
