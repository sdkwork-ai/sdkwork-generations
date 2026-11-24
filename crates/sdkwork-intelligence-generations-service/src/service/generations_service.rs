//! Core generations service implementation.

use std::sync::Arc;

use crate::config::GenerationsConfig;
use crate::context::GenerationsRequestContext;
use crate::domain::models::{
    CreateGenerationCommandRequest, FavoriteGenerationRequest, GenerationCommandResponse,
    GenerationModality, GenerationRecord, GenerationResult, GenerationStatus,
    GenerationTimelineEvent, PageInfo, SaveGenerationResultToAssetsRequest,
};
use crate::domain::pricing::{
    GenerationPricingError, GenerationPricingEstimate, GenerationPricingEstimateRequest,
    GenerationPricingPort, GenerationPricingScope, UnconfiguredGenerationPricingPort,
};
use crate::error::GenerationsError;
use crate::ports::{
    AssetPort, CreateGenerationParams, GenerationDispatchOutcome, GenerationOwnerScope,
    GenerationProvider, GenerationRepository, GenerationResultRepository, GenerationUsageFact,
    GenerationUsagePort, GenerationUsageSource, ListGenerationsParams, ListResultsParams,
    ListTimelineParams, TimelineRepository, UpdateGenerationProviderStateParams,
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
        }
    }

    /// Replace the pricing port (builder style) so the composition host can
    /// inject its own credit-estimation implementation.
    pub fn with_pricing_port(mut self, pricing_port: Arc<dyn GenerationPricingPort>) -> Self {
        self.pricing_port = pricing_port;
        self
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
    /// onto HTTP semantics in the handler (`NotConfigured` → 501, `Backend`
    /// → 503). Unpriced commands are a successful response with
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
        validate_creation_parameters(&command.parameters)?;
        let provider = resolve_provider(state, &modality, operation_type)?;

        let created = state
            .repository
            .create(CreateGenerationParams {
                // Server-authoritative: the authenticated session tenant, never
                // a client-supplied context selector (API_SPEC §10.0/§14).
                tenant_id: context.http.tenant_id.clone(),
                user_id: context.http.user_id.clone(),
                conversation_id: normalize_conversation_id(&command.conversation_id),
                modality: modality.to_string(),
                operation_type: operation_type.to_string(),
                source_provider: Some(provider.vendor().to_string()),
                source_job_id: None,
                prompt_preview: Some(truncate_preview(&command.prompt)),
                organization_id: command.organization_id.clone(),
                metadata: command_metadata(command),
                input_asset_ids: command.input_asset_ids.clone().unwrap_or_default(),
            })
            .await?;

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
                return Err(error);
            }
        };

        let final_record = persist_outcome(state, outcome, GenerationUsageSource::Dispatch).await?;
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
    pub async fn list_generations(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        params: ListGenerationsParams,
    ) -> Result<(Vec<GenerationRecord>, PageInfo), GenerationsError> {
        let scope = owner_scope(context);
        let (items, next_cursor, has_more) = state.repository.list(&scope, params).await?;
        Ok((items, PageInfo::cursor(next_cursor, has_more)))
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
        let scope = owner_scope(context);
        state
            .repository
            .cancel(&scope, id, reason)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(id.to_string()))
    }

    /// Retry a generation owned by the authenticated user.
    pub async fn retry_generation(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        id: &str,
        reason: Option<&str>,
    ) -> Result<GenerationRecord, GenerationsError> {
        let scope = owner_scope(context);
        state
            .repository
            .retry(&scope, id, reason)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(id.to_string()))
    }

    /// Set the favorite flag on a generation owned by the authenticated user.
    pub async fn favorite_generation(
        state: &GenerationsServiceState,
        context: &GenerationsRequestContext,
        id: &str,
        request: &FavoriteGenerationRequest,
    ) -> Result<GenerationRecord, GenerationsError> {
        let scope = owner_scope(context);
        state
            .repository
            .set_favorite(&scope, id, request.favorite)
            .await?
            .ok_or_else(|| GenerationsError::NotFound(id.to_string()))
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
        let result = state
            .asset_port
            .save_generation_result(&generation, &result, request, context)
            .await?;
        state.result_repository.update(&result).await
    }

    // -- Auto-save ---------------------------------------------------------

    /// Conditionally auto-save all results for a completed generation.
    ///
    /// Called by the job dispatch layer when a generation reaches `succeeded`
    /// status and `auto_save_to_assets` is enabled in configuration. Failures
    /// are traced but do not propagate as errors.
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
/// non-default vendor — `nano-banana` images, `kling` video, `elevenlabs`
/// speech, `minimax` music — and polling stops without reporting anything.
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
    let result_count = outcome.results.len() as i64;

    for result in &outcome.results {
        state.result_repository.create(result).await?;
    }
    for event in &outcome.timeline_events {
        state.timeline_repository.append(event).await.ok();
    }

    let updated = state
        .repository
        .update_provider_state(UpdateGenerationProviderStateParams {
            id: generation_id.clone(),
            status: Some(outcome.record.status.to_string()),
            source_job_id: outcome.record.source_job_id.clone(),
            source_provider: outcome.record.source_provider.clone(),
            result_count: Some(result_count as i32),
            ..Default::default()
        })
        .await?
        .unwrap_or(outcome.record);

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
/// `None` means "no such generation" to the callers — `get_generation` turns
/// it into a 404 — so "nothing to do yet" must hand the stored record back.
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
                            // `drive://` references are private to the drive
                            // app; no vendor can fetch them and no server-side
                            // resolution exists to translate one.
                            !value.trim().is_empty() && !value.trim().starts_with("drive://")
                        })
                        .unwrap_or(false)
                })
            });
            if !usable {
                return Err(invalid(&format!(
                    "{label} references must carry a fetchable url; asset ids are not resolved server-side yet"
                )));
            }
        }
    }
    if let Some(speed) = number_from(&["speed"]) {
        if !(0.1..=10.0).contains(&speed) {
            return Err(invalid("speed must be between 0.1 and 10"));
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

/// Normalizes the client conversation grouping key: trimmed, capped at 128
/// characters, empty means absent. The key is opaque grouping metadata, never
/// a context selector.
fn normalize_conversation_id(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|trimmed| !trimmed.is_empty())
        .map(|trimmed| {
            if trimmed.chars().count() > 128 {
                trimmed.chars().take(128).collect()
            } else {
                trimmed.to_owned()
            }
        })
}

/// Truncate a prompt to the persisted preview length.
fn truncate_preview(prompt: &str) -> String {
    prompt.chars().take(PROMPT_PREVIEW_MAX_CHARS).collect()
}

/// Build the persisted parameter snapshot for a generation command.
fn command_metadata(command: &CreateGenerationCommandRequest) -> serde_json::Value {
    serde_json::json!({
        "model": command.model,
        "parameters": command.parameters,
    })
}

/// Current UTC timestamp in RFC 3339 format.
fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}
