//! Gateway bootstrap for sdkwork-generations.

use std::sync::Arc;

use axum::Router;
use sdkwork_database_sqlx::DatabasePool;
pub use sdkwork_web_bootstrap::ApiAssemblyContribution;
use sdkwork_web_bootstrap::{PgPoolReadinessCheck, ReadinessCheck, WebModule};
use sdkwork_web_core::HttpRouteManifest;

pub use sdkwork_intelligence_generations_service::domain::pricing::{
    GenerationPricingError, GenerationPricingEstimate, GenerationPricingEstimateLine,
    GenerationPricingEstimateRequest, GenerationPricingPort, GenerationPricingScope,
};

pub type ApiAssembly = ApiAssemblyContribution;

const DEFAULT_RECONCILIATION_INTERVAL_SECONDS: u64 = 15;
const RECONCILIATION_BATCH_SIZE: i64 = 50;

fn reconciliation_interval_seconds() -> Option<u64> {
    match std::env::var("SDKWORK_GENERATIONS_RECONCILIATION_INTERVAL_SECONDS") {
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(0) => None,
            Ok(seconds) => Some(seconds),
            Err(_) => {
                tracing::warn!(
                    value = %raw,
                    "invalid SDKWORK_GENERATIONS_RECONCILIATION_INTERVAL_SECONDS; using default"
                );
                Some(DEFAULT_RECONCILIATION_INTERVAL_SECONDS)
            }
        },
        Err(_) => Some(DEFAULT_RECONCILIATION_INTERVAL_SECONDS),
    }
}

/// Runs the bounded background reconciliation loop for non-terminal generations.
///
/// Owner: the application process; the detached task lives until process exit.
/// Request handlers never poll vendors for multiple list rows, so this worker
/// is the single path that settles pending generations in the background.
fn spawn_reconciliation_worker(
    state: sdkwork_intelligence_generations_service::GenerationsServiceState,
) {
    let Some(interval_seconds) = reconciliation_interval_seconds() else {
        tracing::info!("generation reconciliation worker disabled");
        return;
    };
    let interval = std::time::Duration::from_secs(interval_seconds);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            match sdkwork_intelligence_generations_service::GenerationsService::reconcile_pending_generations(
                &state,
                RECONCILIATION_BATCH_SIZE,
            )
            .await
            {
                Ok(report) if report.scanned > 0 => {
                    tracing::debug!(
                        scanned = report.scanned,
                        settled = report.settled,
                        pending = report.pending,
                        "generation reconciliation pass complete"
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        "generation reconciliation pass failed"
                    );
                }
            }
        }
    });
}

async fn assemble_business_routes(
    pool: sqlx::PgPool,
    pricing_port: Option<Arc<dyn GenerationPricingPort>>,
    spawn_reconciler: bool,
) -> Router {
    let generation_repo = Arc::new(repository::PostgresGenerationRepository::new(pool.clone()));
    let result_repo = Arc::new(repository::PostgresGenerationResultRepository::new(
        pool.clone(),
    ));
    let timeline_repo = Arc::new(repository::PostgresTimelineRepository::new(pool.clone()));
    let config = Arc::new(sdkwork_intelligence_generations_service::GenerationsConfig::from_env());
    let providers = sdkwork_generations_provider_adapter::build_providers_from_env()
        .unwrap_or_else(|error| {
            tracing::error!(error = %error, "generations providers disabled; creation endpoints will fail");
            Arc::new(Vec::new())
        });
    // The registry is the first thing to check when a generation command answers
    // `50201 provider error: no provider registered`: an empty set here means the
    // media gateway target could not be resolved at composition time, so every
    // modality-specific dispatch has nowhere to go.
    if providers.is_empty() {
        tracing::error!(
            env = "SDKWORK_GENERATIONS_MEDIA_GATEWAY_BASE_URL",
            "generations provider registry is EMPTY: image/video/music/voice/sfx commands will \
             answer 50201 until a media gateway target is configured"
        );
    } else {
        tracing::info!(
            count = providers.len(),
            "generations media providers registered"
        );
    }
    let asset_port: Arc<dyn sdkwork_intelligence_generations_service::ports::provider::AssetPort> =
        match sdkwork_generations_delivery_adapter::CloudRouterGenerationAssetPort::from_env() {
            Ok(port) => Arc::new(port),
            Err(error) => {
                tracing::error!(
                    error = %error,
                    "generations asset catalog disabled; saving a result to assets will answer 502"
                );
                Arc::new(sdkwork_intelligence_generations_service::UnconfiguredGenerationAssetPort)
            }
        };
    let usage_port = Arc::new(repository::PostgresGenerationUsageRecorder::new(
        pool.clone(),
    ));
    let admin_repository =
        Arc::new(crate::admin_repository::PostgresGenerationAdminRepository::new(pool.clone()));
    let speech_catalog: Option<
        Arc<dyn sdkwork_intelligence_generations_service::ports::SpeechCatalogPort>,
    > = match sdkwork_generations_provider_adapter::CloudRouterSpeechCatalog::from_env() {
        Ok(catalog) => Some(Arc::new(catalog)),
        Err(error) => {
            tracing::error!(
                error = %error,
                "generations speech voice catalog disabled; voice options will answer 502"
            );
            None
        }
    };

    let mut state = sdkwork_intelligence_generations_service::GenerationsServiceState::new(
        generation_repo,
        result_repo,
        timeline_repo,
        config,
        providers,
        asset_port,
        usage_port,
    )
    .with_pricing_port(pricing_port.unwrap_or_else(|| {
        Arc::new(sdkwork_intelligence_generations_service::UnconfiguredGenerationPricingPort)
    }))
    .with_admin_repository(admin_repository);
    if let Some(speech_catalog) = speech_catalog {
        state = state.with_speech_catalog_port(speech_catalog);
    }
    match sdkwork_generations_delivery_adapter::CloudRouterDeliveryPolicyResolver::from_env() {
        Ok(resolver) => {
            state = state.with_delivery_resolver(Arc::new(resolver));
        }
        Err(error) => {
            tracing::warn!(
                error = %error,
                "generation delivery policy resolver is unavailable; using the remote-only default"
            );
        }
    }
    // Real `to_drive` executor: copies provider-hosted results into SDKWork
    // Drive through the shared uploader service and returns the Drive file id.
    // Only invoked when the storage-center policy resolved to `to_drive`.
    state = state.with_drive_delivery_port(Arc::new(
        sdkwork_generations_delivery_adapter::CloudRouterDriveDeliveryAdapter::new(pool.clone()),
    ));

    if spawn_reconciler {
        spawn_reconciliation_worker(state.clone());
    }
    let app_router = sdkwork_routes_generations_app_api::build_router().with_state(state.clone());
    let backend_router = sdkwork_routes_generations_backend_api::build_router().with_state(state);
    app_router.merge(backend_router)
}

fn build_api_contribution(
    router: Router,
    readiness_check: Arc<dyn ReadinessCheck>,
) -> Result<ApiAssembly, String> {
    ApiAssemblyContribution::from_openapi_documents(
        "sdkwork-generations",
        "SDKWork Generations App API",
        router,
        build_route_manifest(),
        openapi_documents()?,
        vec![sdkwork_routes_generations_http_shared::generations_request_context_injector()],
        readiness_check,
    )
}

fn openapi_documents() -> Result<Vec<serde_json::Value>, String> {
    [
        (
            "sdkwork-generations-app-api",
            include_str!("../../../sdks/sdkwork-generations-app-sdk/openapi/sdkwork-generations-app-api.openapi.json"),
        ),
        (
            "sdkwork-generations-backend-api",
            include_str!("../../../sdks/sdkwork-generations-backend-sdk/openapi/sdkwork-generations-backend-api.openapi.json"),
        ),
    ]
    .into_iter()
    .map(|(owner, source)| {
        serde_json::from_str(source).map_err(|error| format!("invalid {owner} OpenAPI: {error}"))
    })
    .collect()
}

/// Assemble the generations application router from environment variables.
pub async fn assemble_api_router() -> Result<ApiAssembly, String> {
    let host = bootstrap_generations_database_from_env().await?;
    let pool = host
        .as_postgres()
        .ok_or_else(|| "Generations assembly requires PostgreSQL".to_string())?
        .clone();
    install_http_service_registry().await;
    build_api_contribution(
        assemble_business_routes(pool.clone(), None, true).await,
        Arc::new(PgPoolReadinessCheck::new(pool)),
    )
}

/// Assemble the generations application router against a caller-provided database pool
/// so the platform cloud gateway can share its process-wide PostgreSQL pool.
pub async fn assemble_api_router_with_pool(pool: DatabasePool) -> Result<ApiAssembly, String> {
    assemble_api_router_with_pool_and_pricing(pool, None).await
}

/// Assemble with an explicit pricing port so the composition host that owns
/// the credit-pricing engine (sdkwork-cloudrouter) can serve
/// `POST /app/v3/api/generations/pricing/estimate` with real rates. `None`
/// keeps the unconfigured port and the endpoint answers 501.
pub async fn assemble_api_router_with_pool_and_pricing(
    pool: DatabasePool,
    pricing_port: Option<Arc<dyn GenerationPricingPort>>,
) -> Result<ApiAssembly, String> {
    let host = bootstrap_generations_database_with_pool(pool).await?;
    let pg_pool = host
        .as_postgres()
        .ok_or_else(|| "Generations assembly requires PostgreSQL".to_string())?
        .clone();
    install_http_service_registry().await;
    build_api_contribution(
        assemble_business_routes(pg_pool.clone(), pricing_port, true).await,
        Arc::new(PgPoolReadinessCheck::new(pg_pool)),
    )
}

/// Installs the process-global database-backed HTTP service registry resolver.
///
/// `APP_SDK_INTEGRATION_SPEC.md` §5.2 and `DISCOVERY_SPEC.md` §12.1 require a
/// consuming backend to install the resolver at bootstrap; without it every
/// [`sdkwork_utils_rust::service_base_url::registry_base_url_or`] call silently
/// degenerates to its configured fallback, so the registry-first resolution the
/// media gateway and asset adapters document never actually happens.
///
/// Degradation is mandated, not incidental: the spec requires that a registry
/// outage `MUST NOT` fail startup, so every failure path here only logs and the
/// callers keep their authored topology values.
async fn install_http_service_registry() {
    let identity = sdkwork_discovery_client::registry_identity_from_env();
    match sdkwork_discovery_client::install_resolver_from_env(
        identity,
        sdkwork_discovery_client::HttpRegistryConfig::from_env(),
    )
    .await
    {
        Some(_) => tracing::info!("HTTP service registry resolver installed"),
        None => tracing::warn!(
            "HTTP service registry resolver is unavailable (no discovery/application database \
             URL or registry schema); backend SDK calls will use authored topology values"
        ),
    }
}

async fn bootstrap_generations_database_from_env() -> Result<DatabasePool, String> {
    sdkwork_generations_database_host::bootstrap_generations_database_from_env()
        .await
        .map_err(|e| e.to_string())
}

async fn bootstrap_generations_database_with_pool(
    pool: DatabasePool,
) -> Result<DatabasePool, String> {
    Ok(pool)
}

/// Runs the generations-owned database lifecycle without constructing HTTP routes.
pub async fn bootstrap_database_from_env() -> Result<(), String> {
    bootstrap_generations_database_from_env().await.map(|_| ())
}

/// Builds the Generations App API contribution for gateway composition.
pub async fn assemble_app_api_contribution() -> Result<ApiAssemblyContribution, String> {
    assemble_api_router().await
}

/// Builds a **served** generations router for an in-process consumer.
///
/// The gateway contribution router is deliberately unwrapped: the host applies
/// the Web Framework once for the whole composition, so wrapping it there would
/// run the pipeline twice. A consumer that dispatches into the surface itself
/// (the Agents generations MCP tool transport, `APPLICATION_GATEWAY_SPEC.md`
/// §2.3 / `APP_SDK_INTEGRATION_SPEC.md` §5.2) is not behind that host
/// pipeline, so it must receive a router that authenticates the caller and
/// projects `GenerationsRequestContext` exactly as an external HTTP request
/// would. This function is that router.
///
/// The state is built from the caller-provided pool; the returned router owns
/// its own service state, provider adapters, and readiness, so it must only be
/// used for in-process dispatch and never be merged into the host router
/// (which already mounts the contribution).
pub async fn served_router_with_pool(pool: DatabasePool) -> Result<axum::Router, String> {
    served_router_with_pool_and_pricing(pool, None).await
}

/// Served router variant that receives the host's credit estimator.
///
/// A gateway that mounts Generations as its own module composes Cloud Router
/// in the same process but does not use Cloud Router's app router, so the
/// `pricing/estimate` command needs the estimator injected here. `None` keeps
/// the unconfigured port (HTTP 501).
pub async fn served_router_with_pool_and_pricing(
    pool: DatabasePool,
    pricing_port: Option<Arc<dyn GenerationPricingPort>>,
) -> Result<axum::Router, String> {
    let host = bootstrap_generations_database_with_pool(pool).await?;
    let pg_pool = host
        .as_postgres()
        .ok_or_else(|| "Generations assembly requires PostgreSQL".to_string())?
        .clone();
    install_http_service_registry().await;
    // The host gateway contribution owns the background reconciliation worker;
    // this in-process router is only mounted next to that host and must not
    // spawn a duplicate polling loop.
    let business_router = assemble_business_routes(pg_pool, pricing_port, false).await;
    Ok(sdkwork_routes_generations_http_shared::build_served_combined_router(business_router).await)
}

fn build_route_manifest() -> HttpRouteManifest {
    sdkwork_routes_generations_http_shared::combined_route_manifest()
}

/// Generations App API route manifest for host gateway composition.
///
/// Host gateways that merge the Generations app surface contribution compose
/// this manifest into their own surface route inventory so the Web Framework
/// honors the Generations routes' declared authentication and permissions
/// (API_ASSEMBLY_SPEC §3).
pub fn app_api_route_manifest() -> HttpRouteManifest {
    build_route_manifest()
}

/// Repository module.
mod repository {
    use async_trait::async_trait;
    use sdkwork_intelligence_generations_service::domain::models::{
        GenerationAttempt, GenerationModality, GenerationRecord, GenerationResult,
        GenerationStatus, GenerationTimelineEvent,
    };
    use sdkwork_intelligence_generations_service::error::GenerationsError;
    use sdkwork_intelligence_generations_service::ports::{
        ActionReservation, CreateGenerationParams, CreationReservation, GenerationOwnerScope,
        GenerationRepository, GenerationResultRepository, GenerationUsageFact, GenerationUsagePort,
        ListGenerationsParams, ListResultsParams, ListTimelineParams, TimelineRepository,
        UpdateGenerationAttemptParams, UpdateGenerationProviderStateParams,
    };

    // -----------------------------------------------------------------------
    // PostgreSQL generation record repository
    // -----------------------------------------------------------------------

    pub struct PostgresGenerationRepository {
        pool: sqlx::PgPool,
    }

    impl PostgresGenerationRepository {
        pub fn new(pool: sqlx::PgPool) -> Self {
            Self { pool }
        }

        /// Load one record by id without an owner predicate.
        ///
        /// Internal dispatch/refresh path only: the record was already resolved
        /// through an owner-scoped read before provider state is written back.
        async fn get_record(&self, id: &str) -> Result<Option<GenerationRecord>, GenerationsError> {
            let row = sqlx::query_as::<_, GenerationRecordRow>(
                "SELECT id, tenant_id, organization_id, conversation_id, user_id, modality, status, operation_type, source_provider, source_job_id, prompt_preview, favorite, result_count, created_at, updated_at FROM generation_record WHERE id = $1",
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;

            Ok(row.map(|r| r.into_record()))
        }

        async fn insert_record(
            &self,
            id: &str,
            params: &CreateGenerationParams,
        ) -> Result<GenerationRecord, GenerationsError> {
            self.insert_record_keyed(id, params, None).await
        }

        async fn insert_record_keyed(
            &self,
            id: &str,
            params: &CreateGenerationParams,
            key: Option<(&str, &str)>,
        ) -> Result<GenerationRecord, GenerationsError> {
            let input_refs = serde_json::to_value(&params.input_asset_ids).map_err(|e| {
                GenerationsError::Internal(format!("failed to serialize input refs: {e}"))
            })?;

            sqlx::query(
                r#"
                INSERT INTO generation_record (
                    id, tenant_id, organization_id, user_id, conversation_id, modality, status,
                    operation_type, source_provider, source_job_id, prompt_preview,
                    parameter_snapshot, input_refs_json, idempotency_key, prompt_hash, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $15, $7, $8, $9, $10, $11, $12,
                        $13, $14, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
                ON CONFLICT DO NOTHING
                "#,
            )
            .bind(&id)
            .bind(&params.tenant_id)
            // The baseline column is `NOT NULL DEFAULT '0'`; binding the Option
            // directly would override that default with NULL for org-less
            // sessions (the request context carries tenant/user only), so the
            // column default is applied here instead.
            .bind(params.organization_id.as_deref().unwrap_or("0"))
            .bind(&params.user_id)
            .bind(&params.conversation_id)
            .bind(&params.modality)
            .bind(&params.operation_type)
            .bind(&params.source_provider)
            .bind(&params.source_job_id)
            .bind(&params.prompt_preview)
            .bind(&params.metadata)
            .bind(&input_refs)
            .bind(key.map(|entry| entry.0))
            .bind(key.map(|entry| entry.1))
            .bind(if params.operation_type == "reservation" { "running" } else { "queued" })
            .execute(&self.pool)
            .await?;

            let row = sqlx::query_as::<_, GenerationRecordRow>(
                "SELECT id, tenant_id, organization_id, conversation_id, user_id, modality, status, operation_type, source_provider, source_job_id, prompt_preview, favorite, result_count, created_at, updated_at FROM generation_record WHERE id = $1",
            ).bind(id).fetch_one(&self.pool).await?;
            Ok(row.into_record())
        }
    }

    #[async_trait]
    impl GenerationRepository for PostgresGenerationRepository {
        async fn create(
            &self,
            params: CreateGenerationParams,
        ) -> Result<GenerationRecord, GenerationsError> {
            let id = uuid::Uuid::new_v4().to_string();
            self.insert_record(&id, &params).await
        }

        async fn create_scoped(
            &self,
            scope: &GenerationOwnerScope,
            id: String,
            mut params: CreateGenerationParams,
        ) -> Result<GenerationRecord, GenerationsError> {
            params.tenant_id = scope.tenant_id.clone();
            params.organization_id =
                Some(scope.organization_id.clone().unwrap_or_else(|| "0".into()));
            params.user_id = scope.user_id.clone();
            let organization_id = scope.organization_id.as_deref().unwrap_or("0");
            let existing = sqlx::query_as::<_, (String, String)>(
                "SELECT operation_type, status FROM generation_record WHERE id = $1 AND tenant_id = $2 AND organization_id = $3 AND user_id = $4",
            ).bind(&id).bind(&scope.tenant_id).bind(organization_id).bind(&scope.user_id)
                .fetch_optional(&self.pool).await?;
            match existing {
                None => self.insert_record(&id, &params).await,
                Some((operation, status)) if operation == "reservation" && status == "queued" => {
                    let refs = serde_json::to_value(&params.input_asset_ids)?;
                    let result = sqlx::query(
                        "UPDATE generation_record SET conversation_id = $2, modality = $3, operation_type = $4, source_provider = $5, prompt_preview = $6, parameter_snapshot = $7, input_refs_json = $8, updated_at = CURRENT_TIMESTAMP WHERE id = $1 AND user_id = $9 AND tenant_id = $10 AND organization_id = $11 AND operation_type = 'reservation' AND status = 'queued'",
                    ).bind(&id).bind(&params.conversation_id).bind(&params.modality).bind(&params.operation_type)
                        .bind(&params.source_provider).bind(&params.prompt_preview).bind(&params.metadata).bind(refs)
                        .bind(&scope.user_id).bind(&scope.tenant_id).bind(organization_id)
                        .execute(&self.pool).await?;
                    if result.rows_affected() != 1 {
                        return Err(GenerationsError::Conflict(
                            "generation claim is no longer active".into(),
                        ));
                    }
                    self.get_for_owner(scope, &id)
                        .await?
                        .ok_or_else(|| GenerationsError::NotFound(id))
                }
                Some(_) => Err(GenerationsError::Conflict(
                    "generation id was already used".into(),
                )),
            }
        }

        async fn reserve_creation(
            &self,
            scope: &GenerationOwnerScope,
            key: &str,
            fingerprint: &str,
            modality: &str,
            _operation_type: &str,
        ) -> Result<CreationReservation, GenerationsError> {
            let mut tx = self.pool.begin().await?;
            let candidate = uuid::Uuid::new_v4().to_string();
            let organization_id = scope.organization_id.as_deref().unwrap_or("0");
            // Serialize first claims per caller without locking unrelated
            // requests. A pending claim is hidden from owner reads/listings.
            // Advisory locks take a bigint key. Build one unambiguous text key
            // with json_build_array instead of a NUL separator: PostgreSQL
            // rejects the NUL character in text values.
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(json_build_array($1::text, $2::text, $3::text, $4::text)::text, 0))")
                .bind(&scope.tenant_id).bind(organization_id).bind(&scope.user_id).bind(key)
                .execute(&mut *tx).await?;
            let existing = sqlx::query_as::<_, (String, Option<String>, String, bool, String)>(
                "SELECT id, prompt_hash, operation_type, (updated_at > CURRENT_TIMESTAMP - INTERVAL '120 seconds') AS fresh, modality FROM generation_record WHERE tenant_id = $1 AND organization_id = $2 AND user_id = $3 AND idempotency_key = $4 FOR UPDATE",
            ).bind(&scope.tenant_id).bind(organization_id).bind(&scope.user_id).bind(key)
                .fetch_optional(&mut *tx).await?;
            let outcome = match existing {
                Some((_, Some(stored), _, _, _)) if stored != fingerprint => {
                    CreationReservation::Conflict
                }
                Some((_, _, operation, fresh, _)) if operation == "reservation" && fresh => {
                    CreationReservation::Conflict
                }
                Some((id, _, operation, false, _)) if operation == "reservation" => {
                    sqlx::query("UPDATE generation_record SET updated_at = CURRENT_TIMESTAMP WHERE id = $1 AND operation_type = 'reservation' AND status = 'queued'")
                        .bind(&id).execute(&mut *tx).await?;
                    CreationReservation::Create { id }
                }
                Some((id, _, _, _, _)) => self
                    .get_for_owner(scope, &id)
                    .await?
                    .map_or(CreationReservation::Conflict, CreationReservation::Replay),
                None if modality.is_empty() => CreationReservation::Conflict,
                None => {
                    sqlx::query("INSERT INTO generation_record (id, tenant_id, organization_id, user_id, modality, operation_type, source_provider, status, idempotency_key, prompt_hash, input_refs_json, parameter_snapshot) VALUES ($1, $2, $3, $4, $5, 'reservation', '', 'queued', $6, $7, '[]'::jsonb, '{}'::jsonb)")
                        .bind(&candidate).bind(&scope.tenant_id).bind(organization_id).bind(&scope.user_id)
                        .bind(modality).bind(key).bind(fingerprint)
                        .execute(&mut *tx).await?;
                    CreationReservation::Create { id: candidate }
                }
            };
            tx.commit().await?;
            Ok(outcome)
        }

        async fn get_for_owner(
            &self,
            scope: &GenerationOwnerScope,
            id: &str,
        ) -> Result<Option<GenerationRecord>, GenerationsError> {
            let row = sqlx::query_as::<_, GenerationRecordRow>(
                "SELECT id, tenant_id, organization_id, conversation_id, user_id, modality, status, operation_type, source_provider, source_job_id, prompt_preview, favorite, result_count, created_at, updated_at FROM generation_record WHERE id = $1 AND tenant_id = $2 AND user_id = $3 AND organization_id = $4 AND operation_type <> 'reservation'",
            )
            .bind(id)
            .bind(&scope.tenant_id)
            .bind(&scope.user_id)
            .bind(scope.organization_id.as_deref().unwrap_or("0"))
            .fetch_optional(&self.pool)
            .await?;

            Ok(row.map(|r| r.into_record()))
        }

        async fn list(
            &self,
            scope: &GenerationOwnerScope,
            params: ListGenerationsParams,
        ) -> Result<(Vec<GenerationRecord>, Option<String>, bool), GenerationsError> {
            let page_size = params.page_size.unwrap_or(20).min(100);
            // The WHERE clause is assembled from the caller's filters; every
            // clause binds its own placeholder so filter values stay parameter
            // data, never SQL text. The cursor is a keyset pair
            // (`<created_at RFC 3339>|<id>`): the previous implementation
            // accepted a cursor and never applied it, so every page repeated
            // the newest rows.
            let mut binds = ListBinds::default();
            if let Some(conversation_id) = params
                .conversation_id
                .as_deref()
                .filter(|v| !v.trim().is_empty())
            {
                binds.conversation_id = Some(conversation_id.trim().to_owned());
            }
            if let Some(status) = params.status.as_deref().filter(|v| !v.trim().is_empty()) {
                binds.status = Some(status.trim().to_owned());
            }
            if let Some(modality) = params.modality.as_deref().filter(|v| !v.trim().is_empty()) {
                binds.modality = Some(modality.trim().to_owned());
            }
            if let Some(operation_type) = params
                .operation_type
                .as_deref()
                .filter(|v| !v.trim().is_empty())
            {
                binds.operation_type = Some(operation_type.trim().to_owned());
            }
            if let Some(q) = params.q.as_deref().filter(|v| !v.trim().is_empty()) {
                binds.q = Some(format!("%{}%", q.trim()));
            }
            if let Some(cursor_id) = params.cursor.as_deref().filter(|v| !v.trim().is_empty()) {
                binds.cursor = Some(decode_list_cursor(cursor_id.trim()).ok_or_else(|| {
                    GenerationsError::InvalidInput(
                        "generation list cursor is not a valid keyset token".to_owned(),
                    )
                })?);
            }
            let sql = assemble_generation_list_sql(
                binds.conversation_id.is_some(),
                binds.status.is_some(),
                binds.modality.is_some(),
                binds.operation_type.is_some(),
                binds.q.is_some(),
                binds.cursor.is_some(),
            );

            // The assembled SQL contains only fixed clause fragments; every
            // filter value binds as a parameter, so the dynamic string carries
            // no injection surface (the audit `AssertSqlSafe` asserts).
            let mut query = sqlx::query_as::<_, GenerationRecordRow>(sqlx::AssertSqlSafe(sql))
                .bind(&scope.tenant_id)
                .bind(&scope.user_id)
                .bind(scope.organization_id.as_deref().unwrap_or("0"));
            if let Some(value) = binds.conversation_id.as_deref() {
                query = query.bind(value);
            }
            if let Some(value) = binds.status.as_deref() {
                query = query.bind(value);
            }
            if let Some(value) = binds.modality.as_deref() {
                query = query.bind(value);
            }
            if let Some(value) = binds.operation_type.as_deref() {
                query = query.bind(value);
            }
            if let Some(value) = binds.q.as_deref() {
                query = query.bind(value);
            }
            if let Some((created_at, _)) = binds.cursor.as_ref() {
                query = query.bind(created_at);
            }
            if let Some((_, id)) = binds.cursor.as_ref() {
                query = query.bind(id);
            }
            query = query.bind(i64::from(page_size + 1));

            let rows = query.fetch_all(&self.pool).await?;

            let has_more = rows.len() > page_size as usize;
            let taken: Vec<GenerationRecordRow> =
                rows.into_iter().take(page_size as usize).collect();
            let next_cursor = if has_more {
                taken.last().map(|row| encode_list_cursor(row))
            } else {
                None
            };
            let items: Vec<GenerationRecord> = taken.into_iter().map(|r| r.into_record()).collect();

            Ok((items, next_cursor, has_more))
        }

        async fn list_pending_for_reconciliation(
            &self,
            limit: i64,
        ) -> Result<Vec<GenerationRecord>, GenerationsError> {
            let rows = sqlx::query_as::<_, GenerationRecordRow>(
                "SELECT id, tenant_id, organization_id, conversation_id, user_id, modality, status, operation_type, source_provider, source_job_id, prompt_preview, favorite, result_count, created_at, updated_at FROM generation_record WHERE operation_type <> 'reservation' AND status NOT IN ('succeeded', 'failed', 'canceled') ORDER BY updated_at ASC, id ASC LIMIT $1",
            )
            .bind(limit.clamp(1, 200))
            .fetch_all(&self.pool)
            .await?;
            Ok(rows
                .into_iter()
                .map(GenerationRecordRow::into_record)
                .collect())
        }

        async fn cancel(
            &self,
            scope: &GenerationOwnerScope,
            id: &str,
            _reason: Option<&str>,
        ) -> Result<Option<GenerationRecord>, GenerationsError> {
            let rows_affected = sqlx::query(
                "UPDATE generation_record SET status = 'canceled', updated_at = $5 WHERE id = $1 AND tenant_id = $2 AND user_id = $3 AND organization_id = $4 AND status NOT IN ('succeeded', 'failed', 'canceled')"
            )
            .bind(id)
                .bind(&scope.tenant_id)
                .bind(&scope.user_id)
                .bind(scope.organization_id.as_deref().unwrap_or("0"))
                .bind(chrono::Utc::now())
                .execute(&self.pool)
                .await?
                .rows_affected();

            if rows_affected > 0 {
                // Keep the attempt log consistent with the canceled record:
                // the in-flight attempt ends as canceled, never as still
                // running, so attempt history cannot misreport the outcome.
                sqlx::query(
                    r#"
                    UPDATE generation_attempt SET
                        status = 'canceled',
                        completed_at = COALESCE(completed_at, CURRENT_TIMESTAMP),
                        updated_at = CURRENT_TIMESTAMP
                    WHERE generation_id = $1
                      AND attempt_no = (
                          SELECT MAX(attempt_no) FROM generation_attempt WHERE generation_id = $1
                      )
                      AND status NOT IN ('succeeded', 'failed', 'canceled')
                    "#,
                )
                .bind(id)
                .execute(&self.pool)
                .await?;
            }

            // Returns the record whether the transition applied or the record
            // was already terminal; a record outside the scope resolves to None.
            self.get_for_owner(scope, id).await
        }

        async fn retry(
            &self,
            scope: &GenerationOwnerScope,
            id: &str,
            _reason: Option<&str>,
        ) -> Result<Option<GenerationRecord>, GenerationsError> {
            let mut tx = self.pool.begin().await?;
            // A retry is a fresh attempt: clear the previous attempt's task
            // identity, error and result count, and drop its media rows, so
            // nothing from the failed/canceled attempt can leak into the new
            // attempt's record or result list. Attempt history itself lives in
            // `generation_attempt` and is preserved.
            let rows_affected = sqlx::query(
                "UPDATE generation_record SET status = 'queued', source_job_id = NULL, error_code = NULL, error_message = NULL, result_count = 0, completed_at = NULL, updated_at = $5 WHERE id = $1 AND tenant_id = $2 AND user_id = $3 AND organization_id = $4 AND status IN ('failed', 'canceled')"
            )
            .bind(id)
                .bind(&scope.tenant_id)
                .bind(&scope.user_id)
                .bind(scope.organization_id.as_deref().unwrap_or("0"))
                .bind(chrono::Utc::now())
                .execute(&mut *tx)
                .await?
            .rows_affected();

            if rows_affected == 0 {
                tx.rollback().await.ok();
                return Ok(None);
            }

            sqlx::query("DELETE FROM generation_result WHERE generation_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;

            self.get_for_owner(scope, id).await
        }

        async fn retry_snapshot(
            &self,
            scope: &GenerationOwnerScope,
            id: &str,
        ) -> Result<Option<serde_json::Value>, GenerationsError> {
            let snapshot = sqlx::query_scalar::<_, serde_json::Value>(
                "SELECT parameter_snapshot FROM generation_record WHERE id = $1 AND tenant_id = $2 AND organization_id = $3 AND user_id = $4 AND operation_type <> 'reservation'",
            )
            .bind(id)
            .bind(&scope.tenant_id)
            .bind(scope.organization_id.as_deref().unwrap_or("0"))
            .bind(&scope.user_id)
            .fetch_optional(&self.pool)
            .await?;
            Ok(snapshot)
        }

        async fn set_favorite(
            &self,
            scope: &GenerationOwnerScope,
            id: &str,
            favorite: bool,
        ) -> Result<Option<GenerationRecord>, GenerationsError> {
            let rows_affected = sqlx::query(
                "UPDATE generation_record SET favorite = $5, updated_at = $6 WHERE id = $1 AND tenant_id = $2 AND user_id = $3 AND organization_id = $4"
            )
            .bind(id)
                .bind(&scope.tenant_id)
                .bind(&scope.user_id)
                .bind(scope.organization_id.as_deref().unwrap_or("0"))
                .bind(favorite)
                .bind(chrono::Utc::now())
            .execute(&self.pool)
            .await?
            .rows_affected();

            if rows_affected == 0 {
                return Ok(None);
            }

            self.get_for_owner(scope, id).await
        }

        async fn update_provider_state(
            &self,
            params: UpdateGenerationProviderStateParams,
        ) -> Result<Option<GenerationRecord>, GenerationsError> {
            let result = sqlx::query(
                r#"
                UPDATE generation_record SET
                    status = COALESCE($2, status),
                    source_job_id = COALESCE($3, source_job_id),
                    source_provider = COALESCE($4, source_provider),
                    result_count = COALESCE($5, result_count),
                    error_code = CASE WHEN $7 THEN NULL ELSE COALESCE($6, error_code) END,
                    error_message = CASE WHEN $7 THEN NULL ELSE COALESCE($8, error_message) END,
                    completed_at = CASE
                        WHEN $2 IN ('succeeded', 'failed', 'canceled') THEN CURRENT_TIMESTAMP
                        ELSE completed_at
                    END,
                    updated_at = CURRENT_TIMESTAMP
                WHERE id = $1
                  AND (
                      status NOT IN ('succeeded', 'failed', 'canceled')
                      OR $2 IN ('succeeded', 'failed', 'canceled')
                  )
                "#,
            )
            .bind(&params.id)
            .bind(&params.status)
            .bind(&params.source_job_id)
            .bind(&params.source_provider)
            .bind(params.result_count)
            .bind(&params.error_code)
            .bind(params.clear_error)
            .bind(&params.error_message)
            .execute(&self.pool)
            .await?;

            if result.rows_affected() == 0 {
                return Ok(None);
            }
            self.get_record(&params.id).await
        }

        async fn save_delivery_snapshot(
            &self,
            snapshot: &sdkwork_intelligence_generations_service::GenerationDeliverySnapshot,
        ) -> Result<(), GenerationsError> {
            sqlx::query(
                r#"
                INSERT INTO generation_delivery (
                    id, generation_id, tenant_id, organization_id, user_id, media_kind,
                    vendor_code, delivery_mode, drive_space_id, drive_folder_node_id,
                    download_deadline_seconds, vendor_asset_ttl_seconds, assets_expires_at,
                    remote_url, delivery_state, source_scope_type, source_scope_id,
                    policy_resolved_at, updated_at
                )
                VALUES (
                    'gen-delivery-' || gen_random_uuid()::text,
                    $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
                    CASE WHEN $12::bigint IS NULL THEN NULL
                         ELSE to_timestamp($12::bigint / 1000.0) END,
                    $13, $14, $15, $16, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP
                )
                ON CONFLICT (generation_id) DO UPDATE SET
                    tenant_id = EXCLUDED.tenant_id,
                    organization_id = EXCLUDED.organization_id,
                    user_id = EXCLUDED.user_id,
                    media_kind = EXCLUDED.media_kind,
                    vendor_code = EXCLUDED.vendor_code,
                    delivery_mode = EXCLUDED.delivery_mode,
                    drive_space_id = EXCLUDED.drive_space_id,
                    drive_folder_node_id = EXCLUDED.drive_folder_node_id,
                    download_deadline_seconds = EXCLUDED.download_deadline_seconds,
                    vendor_asset_ttl_seconds = EXCLUDED.vendor_asset_ttl_seconds,
                    assets_expires_at = EXCLUDED.assets_expires_at,
                    remote_url = EXCLUDED.remote_url,
                    delivery_state = EXCLUDED.delivery_state,
                    source_scope_type = EXCLUDED.source_scope_type,
                    source_scope_id = EXCLUDED.source_scope_id,
                    updated_at = CURRENT_TIMESTAMP
                "#,
            )
            .bind(&snapshot.generation_id)
            .bind(&snapshot.tenant_id)
            .bind(&snapshot.organization_id)
            .bind(&snapshot.user_id)
            .bind(&snapshot.media_kind)
            .bind(&snapshot.vendor_code)
            .bind(snapshot.delivery_mode.as_str())
            .bind(&snapshot.drive_space_id)
            .bind(&snapshot.drive_folder_node_id)
            .bind(snapshot.download_deadline_seconds)
            .bind(snapshot.vendor_asset_ttl_seconds)
            .bind(snapshot.assets_expires_at_epoch_ms)
            .bind(&snapshot.remote_url)
            .bind(snapshot.delivery_state.as_str())
            .bind(&snapshot.source_scope_type)
            .bind(&snapshot.source_scope_id)
            .execute(&self.pool)
            .await?;
            Ok(())
        }

        async fn get_delivery_snapshot(
            &self,
            generation_id: &str,
        ) -> Result<
            Option<sdkwork_intelligence_generations_service::GenerationDeliverySnapshot>,
            GenerationsError,
        > {
            let row = sqlx::query_as::<_, GenerationDeliveryRow>(
                r#"
                SELECT generation_id, tenant_id, organization_id, user_id, media_kind,
                       vendor_code, delivery_mode, drive_space_id, drive_folder_node_id,
                       download_deadline_seconds, vendor_asset_ttl_seconds, assets_expires_at,
                       remote_url, delivery_state, source_scope_type, source_scope_id
                FROM generation_delivery
                WHERE generation_id = $1
                "#,
            )
            .bind(generation_id)
            .fetch_optional(&self.pool)
            .await?;
            Ok(row.map(|row| row.into_snapshot()))
        }

        async fn begin_attempt(
            &self,
            generation_id: &str,
            trigger: &str,
            requested_model: Option<&str>,
        ) -> Result<Option<i32>, GenerationsError> {
            let mut tx = self.pool.begin().await?;
            // Lock the record so concurrent dispatch/retry cannot allocate
            // the same attempt number twice.
            let record = sqlx::query_as::<_, (String, Option<String>)>(
                "SELECT tenant_id, source_provider FROM generation_record WHERE id = $1 FOR UPDATE",
            )
            .bind(generation_id)
            .fetch_optional(&mut *tx)
            .await?;
            let Some((tenant_id, source_provider)) = record else {
                tx.rollback().await.ok();
                return Ok(None);
            };
            let attempt_no: i32 = sqlx::query_scalar(
                "SELECT COALESCE(MAX(attempt_no), 0) + 1 FROM generation_attempt WHERE generation_id = $1",
            )
            .bind(generation_id)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query(
                r#"
                INSERT INTO generation_attempt (
                    id, generation_id, tenant_id, attempt_no, trigger, source_provider,
                    requested_model, status
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, 'queued')
                "#,
            )
            .bind(format!("generation-attempt:{}", uuid::Uuid::new_v4()))
            .bind(generation_id)
            .bind(&tenant_id)
            .bind(attempt_no)
            .bind(trigger)
            .bind(source_provider.unwrap_or_default())
            .bind(requested_model)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(Some(attempt_no))
        }

        async fn update_current_attempt(
            &self,
            generation_id: &str,
            params: UpdateGenerationAttemptParams,
        ) -> Result<(), GenerationsError> {
            sqlx::query(
                r#"
                UPDATE generation_attempt SET
                    source_provider = COALESCE($2, source_provider),
                    source_job_id = COALESCE($3, source_job_id),
                    status = COALESCE($4, status),
                    error_code = CASE WHEN $8 THEN NULL ELSE COALESCE($5, error_code) END,
                    error_message = CASE WHEN $8 THEN NULL ELSE COALESCE($6, error_message) END,
                    result_count = COALESCE($7, result_count),
                    completed_at = CASE
                        WHEN $4 IN ('succeeded', 'failed', 'canceled')
                            THEN COALESCE(completed_at, CURRENT_TIMESTAMP)
                        ELSE completed_at
                    END,
                    updated_at = CURRENT_TIMESTAMP
                WHERE generation_id = $1
                  AND attempt_no = (
                      SELECT MAX(attempt_no) FROM generation_attempt WHERE generation_id = $1
                  )
                "#,
            )
            .bind(generation_id)
            .bind(&params.source_provider)
            .bind(&params.source_job_id)
            .bind(&params.status)
            .bind(&params.error_code)
            .bind(&params.error_message)
            .bind(params.result_count)
            .bind(params.clear_error)
            .execute(&self.pool)
            .await?;
            Ok(())
        }

        async fn list_attempts(
            &self,
            scope: &GenerationOwnerScope,
            generation_id: &str,
        ) -> Result<Vec<GenerationAttempt>, GenerationsError> {
            let rows = sqlx::query_as::<_, GenerationAttemptRow>(
                r#"
                SELECT a.id, a.generation_id, a.tenant_id, a.attempt_no, a.trigger,
                       a.source_provider, a.requested_model, a.source_job_id, a.status,
                       a.error_code, a.error_message, a.result_count,
                       a.started_at, a.completed_at, a.updated_at
                FROM generation_attempt a
                JOIN generation_record r ON r.id = a.generation_id
                WHERE a.generation_id = $1
                  AND r.tenant_id = $2 AND r.user_id = $3
                  AND COALESCE(r.organization_id, '0') = $4
                ORDER BY a.attempt_no DESC
                "#,
            )
            .bind(generation_id)
            .bind(&scope.tenant_id)
            .bind(&scope.user_id)
            .bind(scope.organization_id.as_deref().unwrap_or("0"))
            .fetch_all(&self.pool)
            .await?;
            Ok(rows.into_iter().map(Into::into).collect())
        }

        async fn reserve_action(
            &self,
            scope: &GenerationOwnerScope,
            key: &str,
            operation: &str,
            generation_id: &str,
            fingerprint: &str,
        ) -> Result<ActionReservation, GenerationsError> {
            let mut tx = self.pool.begin().await?;
            let organization_id = scope.organization_id.as_deref().unwrap_or("0");
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(json_build_array($1::text, $2::text, $3::text, $4::text)::text, 0))")
                .bind(&scope.tenant_id).bind(organization_id).bind(&scope.user_id).bind(key)
                .execute(&mut *tx).await?;
            let existing = sqlx::query_as::<_, (String, String, Option<serde_json::Value>, bool)>(
                "SELECT operation_type, request_hash, response_json, (updated_at > CURRENT_TIMESTAMP - INTERVAL '120 seconds') AS fresh FROM generation_action_receipt WHERE tenant_id = $1 AND organization_id = $2 AND user_id = $3 AND idempotency_key = $4 FOR UPDATE",
            ).bind(&scope.tenant_id).bind(organization_id).bind(&scope.user_id).bind(key)
                .fetch_optional(&mut *tx).await?;
            let outcome = match existing {
                Some((stored_operation, stored_hash, _, _))
                    if stored_operation != operation || stored_hash != fingerprint =>
                {
                    ActionReservation::Conflict
                }
                Some((_, _, Some(response), _)) => ActionReservation::Replay(response),
                Some((_, _, None, true)) => ActionReservation::Conflict,
                Some((_, _, None, false)) => {
                    sqlx::query(
                        "UPDATE generation_action_receipt SET operation_type = $5, generation_id = $6, request_hash = $7, updated_at = CURRENT_TIMESTAMP WHERE tenant_id = $1 AND organization_id = $2 AND user_id = $3 AND idempotency_key = $4 AND response_json IS NULL",
                    )
                    .bind(&scope.tenant_id).bind(organization_id).bind(&scope.user_id).bind(key)
                    .bind(operation).bind(generation_id).bind(fingerprint)
                    .execute(&mut *tx).await?;
                    ActionReservation::Proceed
                }
                None => {
                    sqlx::query(
                        "INSERT INTO generation_action_receipt (tenant_id, organization_id, user_id, idempotency_key, operation_type, generation_id, request_hash, response_json) VALUES ($1, $2, $3, $4, $5, $6, $7, NULL)",
                    )
                    .bind(&scope.tenant_id).bind(organization_id).bind(&scope.user_id).bind(key)
                    .bind(operation).bind(generation_id).bind(fingerprint)
                    .execute(&mut *tx).await?;
                    ActionReservation::Proceed
                }
            };
            tx.commit().await?;
            Ok(outcome)
        }

        async fn complete_action(
            &self,
            scope: &GenerationOwnerScope,
            key: &str,
            operation: &str,
            response: &serde_json::Value,
        ) -> Result<(), GenerationsError> {
            sqlx::query(
                "UPDATE generation_action_receipt SET response_json = $5, updated_at = CURRENT_TIMESTAMP WHERE tenant_id = $1 AND organization_id = $2 AND user_id = $3 AND idempotency_key = $4 AND operation_type = $6",
            )
            .bind(&scope.tenant_id)
            .bind(scope.organization_id.as_deref().unwrap_or("0"))
            .bind(&scope.user_id)
            .bind(key)
            .bind(response)
            .bind(operation)
            .execute(&self.pool)
            .await?;
            Ok(())
        }

        async fn release_action(
            &self,
            scope: &GenerationOwnerScope,
            key: &str,
            operation: &str,
        ) -> Result<(), GenerationsError> {
            sqlx::query(
                "DELETE FROM generation_action_receipt WHERE tenant_id = $1 AND organization_id = $2 AND user_id = $3 AND idempotency_key = $4 AND operation_type = $5 AND response_json IS NULL",
            )
            .bind(&scope.tenant_id)
            .bind(scope.organization_id.as_deref().unwrap_or("0"))
            .bind(&scope.user_id)
            .bind(key)
            .bind(operation)
            .execute(&self.pool)
            .await?;
            Ok(())
        }

        async fn get_auto_save_preference(
            &self,
            scope: &GenerationOwnerScope,
        ) -> Result<Option<bool>, GenerationsError> {
            let enabled = sqlx::query_scalar::<_, bool>(
                "SELECT auto_save_to_drive FROM generation_storage_preference WHERE tenant_id = $1 AND organization_id = $2 AND user_id = $3",
            )
            .bind(&scope.tenant_id)
            .bind(scope.organization_id.as_deref().unwrap_or("0"))
            .bind(&scope.user_id)
            .fetch_optional(&self.pool)
            .await?;
            Ok(enabled)
        }

        async fn set_auto_save_preference(
            &self,
            scope: &GenerationOwnerScope,
            enabled: bool,
        ) -> Result<(), GenerationsError> {
            sqlx::query(
                "INSERT INTO generation_storage_preference (tenant_id, organization_id, user_id, auto_save_to_drive, updated_at) VALUES ($1, $2, $3, $4, CURRENT_TIMESTAMP) ON CONFLICT (tenant_id, organization_id, user_id) DO UPDATE SET auto_save_to_drive = EXCLUDED.auto_save_to_drive, updated_at = CURRENT_TIMESTAMP",
            )
            .bind(&scope.tenant_id)
            .bind(scope.organization_id.as_deref().unwrap_or("0"))
            .bind(&scope.user_id)
            .bind(enabled)
            .execute(&self.pool)
            .await?;
            Ok(())
        }
    }

    #[derive(sqlx::FromRow)]
    struct GenerationRecordRow {
        id: String,
        tenant_id: String,
        organization_id: Option<String>,
        conversation_id: Option<String>,
        user_id: String,
        modality: String,
        status: String,
        operation_type: String,
        source_provider: Option<String>,
        source_job_id: Option<String>,
        prompt_preview: Option<String>,
        favorite: bool,
        result_count: i32,
        created_at: sqlx::types::time::OffsetDateTime,
        updated_at: sqlx::types::time::OffsetDateTime,
    }

    /// Assembles the generation list SQL. Every filter is a fixed clause
    /// fragment and every value binds as a parameter — filter presence only
    /// decides which clauses and placeholder numbers appear, never the text
    /// of a value. The owner predicate (`tenant_id`, `user_id`) is always
    /// present: a page only ever contains the caller's own records.
    fn assemble_generation_list_sql(
        conversation_id: bool,
        status: bool,
        modality: bool,
        operation_type: bool,
        q: bool,
        cursor: bool,
    ) -> String {
        let mut sql = String::from(
            "SELECT id, tenant_id, organization_id, conversation_id, user_id, modality, status, operation_type, source_provider, source_job_id, prompt_preview, favorite, result_count, created_at, updated_at FROM generation_record WHERE tenant_id = $1 AND user_id = $2 AND organization_id = $3 AND operation_type <> 'reservation'",
        );
        let mut placeholder = 4usize;
        if conversation_id {
            sql.push_str(&format!(" AND conversation_id = ${placeholder}"));
            placeholder += 1;
        }
        if status {
            sql.push_str(&format!(" AND status = ${placeholder}"));
            placeholder += 1;
        }
        if modality {
            sql.push_str(&format!(" AND modality = ${placeholder}"));
            placeholder += 1;
        }
        if operation_type {
            sql.push_str(&format!(" AND operation_type = ${placeholder}"));
            placeholder += 1;
        }
        if q {
            sql.push_str(&format!(" AND prompt_preview ILIKE ${placeholder}"));
            placeholder += 1;
        }
        if cursor {
            sql.push_str(&format!(
                " AND (created_at, id) < (${placeholder}::timestamptz, ${cursor_placeholder})",
                placeholder = placeholder,
                cursor_placeholder = placeholder + 1,
            ));
            placeholder += 2;
        }
        sql.push_str(" ORDER BY created_at DESC, id DESC");
        sql.push_str(&format!(" LIMIT ${placeholder}"));
        sql
    }

    /// Filter values collected before the list SQL is assembled, so clause
    /// text and bind order cannot drift apart.
    #[derive(Default)]
    struct ListBinds {
        conversation_id: Option<String>,
        status: Option<String>,
        modality: Option<String>,
        operation_type: Option<String>,
        q: Option<String>,
        cursor: Option<(time::OffsetDateTime, String)>,
    }

    /// Encodes the keyset cursor as `<created_at RFC 3339>|<record id>`.
    fn encode_list_cursor(row: &GenerationRecordRow) -> String {
        format!(
            "{}|{}",
            row.created_at
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
            row.id
        )
    }

    /// Decodes a keyset cursor; `None` marks a malformed token.
    fn decode_list_cursor(cursor: &str) -> Option<(sqlx::types::time::OffsetDateTime, String)> {
        let (created_at, id) = cursor.split_once('|')?;
        let created_at =
            time::OffsetDateTime::parse(created_at, &time::format_description::well_known::Rfc3339)
                .ok()?;
        let id = id.trim().to_owned();
        (!id.is_empty()).then_some((created_at, id))
    }

    impl GenerationRecordRow {
        fn into_record(self) -> GenerationRecord {
            GenerationRecord {
                id: self.id,
                tenant_id: self.tenant_id,
                organization_id: self.organization_id,
                conversation_id: self.conversation_id,
                user_id: self.user_id,
                modality: GenerationModality::parse(&self.modality)
                    .unwrap_or(GenerationModality::Image),
                status: GenerationStatus::parse(&self.status).unwrap_or(GenerationStatus::Queued),
                operation_type: self.operation_type,
                source_provider: self.source_provider,
                source_job_id: self.source_job_id,
                prompt_preview: self.prompt_preview,
                favorite: self.favorite,
                result_count: self.result_count,
                created_at: rfc3339_timestamp(self.created_at),
                updated_at: rfc3339_timestamp(self.updated_at),
            }
        }
    }

    #[derive(sqlx::FromRow)]
    struct GenerationAttemptRow {
        id: String,
        generation_id: String,
        tenant_id: String,
        attempt_no: i32,
        trigger: String,
        source_provider: String,
        requested_model: Option<String>,
        source_job_id: Option<String>,
        status: String,
        error_code: Option<String>,
        error_message: Option<String>,
        result_count: i32,
        started_at: sqlx::types::time::OffsetDateTime,
        completed_at: Option<sqlx::types::time::OffsetDateTime>,
        updated_at: sqlx::types::time::OffsetDateTime,
    }

    impl From<GenerationAttemptRow> for GenerationAttempt {
        fn from(row: GenerationAttemptRow) -> Self {
            GenerationAttempt {
                id: row.id,
                generation_id: row.generation_id,
                tenant_id: row.tenant_id,
                attempt_no: row.attempt_no,
                trigger: row.trigger,
                source_provider: row.source_provider,
                requested_model: row.requested_model,
                source_job_id: row.source_job_id,
                status: GenerationStatus::parse(&row.status).unwrap_or(GenerationStatus::Queued),
                error_code: row.error_code,
                error_message: row.error_message,
                result_count: row.result_count,
                started_at: rfc3339_timestamp(row.started_at),
                completed_at: row.completed_at.map(rfc3339_timestamp),
                updated_at: rfc3339_timestamp(row.updated_at),
            }
        }
    }

    #[derive(sqlx::FromRow)]
    struct GenerationDeliveryRow {
        generation_id: String,
        tenant_id: String,
        organization_id: String,
        user_id: String,
        media_kind: String,
        vendor_code: Option<String>,
        delivery_mode: String,
        drive_space_id: Option<String>,
        drive_folder_node_id: Option<String>,
        download_deadline_seconds: Option<i32>,
        vendor_asset_ttl_seconds: Option<i32>,
        assets_expires_at: Option<sqlx::types::time::OffsetDateTime>,
        remote_url: Option<String>,
        delivery_state: String,
        source_scope_type: Option<String>,
        source_scope_id: Option<String>,
    }

    impl GenerationDeliveryRow {
        fn into_snapshot(
            self,
        ) -> sdkwork_intelligence_generations_service::GenerationDeliverySnapshot {
            use sdkwork_intelligence_generations_service::{
                GenerationDeliveryMode, GenerationDeliverySnapshot, GenerationDeliveryState,
            };
            GenerationDeliverySnapshot {
                generation_id: self.generation_id,
                tenant_id: self.tenant_id,
                organization_id: self.organization_id,
                user_id: self.user_id,
                media_kind: self.media_kind,
                vendor_code: self.vendor_code,
                delivery_mode: GenerationDeliveryMode::parse(&self.delivery_mode)
                    .unwrap_or(GenerationDeliveryMode::RemoteOnly),
                drive_space_id: self.drive_space_id,
                drive_folder_node_id: self.drive_folder_node_id,
                download_deadline_seconds: self.download_deadline_seconds,
                vendor_asset_ttl_seconds: self.vendor_asset_ttl_seconds,
                source_scope_type: self.source_scope_type,
                source_scope_id: self.source_scope_id,
                assets_expires_at_epoch_ms: self
                    .assets_expires_at
                    .map(|value| value.unix_timestamp_nanos() / 1_000_000)
                    .map(|value| value as i64),
                remote_url: self.remote_url,
                delivery_state: GenerationDeliveryState::parse(&self.delivery_state)
                    .unwrap_or(GenerationDeliveryState::Pending),
            }
        }
    }

    #[test]
    fn list_sql_without_filters_binds_owner_and_limit_only() {
        let sql = assemble_generation_list_sql(false, false, false, false, false, false);
        assert!(sql.contains("WHERE tenant_id = $1 AND user_id = $2 AND organization_id = $3"));
        assert!(sql.ends_with("ORDER BY created_at DESC, id DESC LIMIT $4"));
        assert!(!sql.contains("conversation_id ="));
        assert!(!sql.contains(" AND status ="));
        assert!(!sql.contains(" AND modality ="));
        assert!(!sql.contains(" AND operation_type ="));
        assert!(!sql.contains("prompt_preview ILIKE"));
    }

    #[test]
    fn list_sql_numbers_every_filter_clause_in_bind_order() {
        let sql = assemble_generation_list_sql(true, true, true, true, true, true);
        assert!(sql.contains(" AND organization_id = $3"));
        assert!(sql.contains(" AND conversation_id = $4"));
        assert!(sql.contains(" AND status = $5"));
        assert!(sql.contains(" AND modality = $6"));
        assert!(sql.contains(" AND operation_type = $7"));
        assert!(sql.contains(" AND prompt_preview ILIKE $8"));
        assert!(sql.contains(" AND (created_at, id) < ($9::timestamptz, $10)"));
        assert!(sql.ends_with("ORDER BY created_at DESC, id DESC LIMIT $11"));
    }

    #[test]
    fn list_sql_keeps_clauses_absent_when_their_filter_is_off() {
        let sql = assemble_generation_list_sql(false, true, false, false, true, false);
        assert!(!sql.contains("conversation_id ="));
        assert!(sql.contains(" AND status = $4"));
        assert!(!sql.contains(" AND modality"));
        assert!(sql.contains(" AND prompt_preview ILIKE $5"));
        assert!(sql.ends_with("LIMIT $6"));
    }

    // -----------------------------------------------------------------------
    // PostgreSQL generation result repository
    // -----------------------------------------------------------------------

    pub struct PostgresGenerationResultRepository {
        pool: sqlx::PgPool,
    }

    impl PostgresGenerationResultRepository {
        pub fn new(pool: sqlx::PgPool) -> Self {
            Self { pool }
        }
    }

    #[async_trait]
    impl GenerationResultRepository for PostgresGenerationResultRepository {
        async fn create(
            &self,
            result: &GenerationResult,
        ) -> Result<GenerationResult, GenerationsError> {
            let snapshot_json = match &result.resource_snapshot {
                Some(resource) => Some(serde_json::to_value(resource).map_err(|e| {
                    GenerationsError::Internal(format!(
                        "failed to serialize resource_snapshot: {e}"
                    ))
                })?),
                None => None,
            };
            sqlx::query(
                r#"
            INSERT INTO generation_result (
                id, generation_id, tenant_id, result_type, drive_space_id, drive_node_id,
                drive_uri, resource_snapshot, asset_id, preview_text, attempt_no, expires_at,
                created_at
            )
            VALUES (
                COALESCE($1, 'gen-result-' || gen_random_uuid()::text),
                $2,
                (SELECT tenant_id FROM generation_record WHERE id = $2),
                $3, $4, $5, $6, $7, $8, $9,
                COALESCE((SELECT MAX(attempt_no) FROM generation_attempt WHERE generation_id = $2), 1),
                NULLIF($10, '')::timestamptz,
                CURRENT_TIMESTAMP
            )
            ON CONFLICT (id) DO NOTHING
                "#,
            )
            .bind(&result.id)
            .bind(&result.generation_id)
            .bind(&result.result_type)
            .bind(&result.drive_space_id)
            .bind(&result.drive_node_id)
            .bind(&result.drive_uri)
            .bind(&snapshot_json)
            .bind(&result.asset_id)
            .bind(&result.preview_text)
            .bind(
                result
                    .resource_snapshot
                    .as_ref()
                    .and_then(|media| media.expires_at.clone()),
            )
            .execute(&self.pool)
            .await?;

            Ok(result.clone())
        }

        async fn replace_for_generation(
            &self,
            generation_id: &str,
            results: &[GenerationResult],
        ) -> Result<(), GenerationsError> {
            let mut tx = self.pool.begin().await?;
            // Replace, never append: a concurrent poll or a retry must not
            // accumulate stale/duplicate media for one generation record.
            sqlx::query("DELETE FROM generation_result WHERE generation_id = $1")
                .bind(generation_id)
                .execute(&mut *tx)
                .await?;
            for result in results {
                let snapshot_json = match &result.resource_snapshot {
                    Some(resource) => Some(serde_json::to_value(resource).map_err(|e| {
                        GenerationsError::Internal(format!(
                            "failed to serialize resource_snapshot: {e}"
                        ))
                    })?),
                    None => None,
                };
                sqlx::query(
                    r#"
                    INSERT INTO generation_result (
                        id, generation_id, tenant_id, result_type, drive_space_id, drive_node_id,
                        drive_uri, resource_snapshot, asset_id, preview_text, attempt_no,
                        expires_at, created_at
                    )
                    VALUES (
                        COALESCE($1, 'gen-result-' || gen_random_uuid()::text),
                        $2,
                        (SELECT tenant_id FROM generation_record WHERE id = $2),
                        $3, $4, $5, $6, $7, $8, $9,
                        COALESCE((SELECT MAX(attempt_no) FROM generation_attempt WHERE generation_id = $2), 1),
                        NULLIF($10, '')::timestamptz,
                        CURRENT_TIMESTAMP
                    )
                    "#,
                )
                .bind(&result.id)
                .bind(&result.generation_id)
                .bind(&result.result_type)
                .bind(&result.drive_space_id)
                .bind(&result.drive_node_id)
                .bind(&result.drive_uri)
                .bind(&snapshot_json)
                .bind(&result.asset_id)
                .bind(&result.preview_text)
                .bind(
                    result
                        .resource_snapshot
                        .as_ref()
                        .and_then(|media| media.expires_at.clone()),
                )
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
            Ok(())
        }

        async fn get(
            &self,
            generation_id: &str,
            result_id: &str,
        ) -> Result<Option<GenerationResult>, GenerationsError> {
            let row = sqlx::query_as::<_, GenerationResultRow>(
                "SELECT id, generation_id, result_type, drive_space_id, drive_node_id, drive_uri, resource_snapshot, asset_id, preview_text, created_at FROM generation_result WHERE id = $1 AND generation_id = $2",
            )
            .bind(result_id)
            .bind(generation_id)
            .fetch_optional(&self.pool)
            .await?;

            Ok(row.map(|r| r.into_result()))
        }

        async fn list(
            &self,
            params: ListResultsParams,
        ) -> Result<(Vec<GenerationResult>, Option<String>, bool), GenerationsError> {
            let page_size = params.page_size.unwrap_or(20).min(100);
            let rows = sqlx::query_as::<_, GenerationResultRow>(
                r#"
                SELECT id, generation_id, result_type, drive_space_id, drive_node_id, drive_uri, resource_snapshot, asset_id, preview_text, created_at
                FROM generation_result
                WHERE generation_id = $1
                ORDER BY created_at ASC
                LIMIT $2
                "#,
            )
            .bind(&params.generation_id)
            .bind(page_size + 1)
            .fetch_all(&self.pool)
            .await?;

            let has_more = rows.len() > page_size as usize;
            let items: Vec<GenerationResult> = rows
                .into_iter()
                .take(page_size as usize)
                .map(|r| r.into_result())
                .collect();

            let next_cursor = if has_more {
                items.last().map(|r| r.id.clone())
            } else {
                None
            };

            Ok((items, next_cursor, has_more))
        }

        async fn list_for_generations(
            &self,
            generation_ids: &[String],
        ) -> Result<
            std::collections::HashMap<String, Vec<GenerationResult>>,
            GenerationsError,
        > {
            let mut grouped: std::collections::HashMap<String, Vec<GenerationResult>> =
                std::collections::HashMap::new();
            if generation_ids.is_empty() {
                return Ok(grouped);
            }
            let rows = sqlx::query_as::<_, GenerationResultRow>(
                r#"
                SELECT id, generation_id, result_type, drive_space_id, drive_node_id, drive_uri,
                       resource_snapshot, asset_id, preview_text, created_at
                FROM (
                    SELECT id, generation_id, result_type, drive_space_id, drive_node_id,
                           drive_uri, resource_snapshot, asset_id, preview_text, created_at,
                           ROW_NUMBER() OVER (
                               PARTITION BY generation_id
                               ORDER BY created_at ASC, id ASC
                           ) AS row_number
                    FROM generation_result
                    WHERE generation_id = ANY($1)
                ) ranked
                WHERE row_number <= 20
                ORDER BY generation_id ASC, created_at ASC, id ASC
                "#,
            )
            .bind(generation_ids)
            .fetch_all(&self.pool)
            .await?;
            for row in rows {
                let result = row.into_result();
                grouped
                    .entry(result.generation_id.clone())
                    .or_default()
                    .push(result);
            }
            Ok(grouped)
        }

        async fn update(
            &self,
            result: &GenerationResult,
        ) -> Result<GenerationResult, GenerationsError> {
            let snapshot_json = match &result.resource_snapshot {
                Some(resource) => Some(serde_json::to_value(resource).map_err(|e| {
                    GenerationsError::Internal(format!(
                        "failed to serialize resource_snapshot: {e}"
                    ))
                })?),
                None => None,
            };
            sqlx::query(
                r#"
                UPDATE generation_result
                SET result_type = $2, drive_space_id = $3, drive_node_id = $4, drive_uri = $5,
                    resource_snapshot = $6, asset_id = $7, preview_text = $8
                WHERE id = $1
                "#,
            )
            .bind(&result.id)
            .bind(&result.result_type)
            .bind(&result.drive_space_id)
            .bind(&result.drive_node_id)
            .bind(&result.drive_uri)
            .bind(&snapshot_json)
            .bind(&result.asset_id)
            .bind(&result.preview_text)
            .execute(&self.pool)
            .await?;

            Ok(result.clone())
        }
    }

    #[derive(sqlx::FromRow)]
    struct GenerationResultRow {
        id: String,
        generation_id: String,
        result_type: String,
        drive_space_id: Option<String>,
        drive_node_id: Option<String>,
        drive_uri: Option<String>,
        resource_snapshot: Option<serde_json::Value>,
        asset_id: Option<String>,
        preview_text: Option<String>,
        created_at: sqlx::types::time::OffsetDateTime,
    }

    impl GenerationResultRow {
        fn into_result(self) -> GenerationResult {
            GenerationResult {
                id: self.id,
                generation_id: self.generation_id,
                result_type: self.result_type,
                drive_space_id: self.drive_space_id,
                drive_node_id: self.drive_node_id,
                drive_uri: self.drive_uri,
                resource_snapshot: serde_json::from_value(
                    self.resource_snapshot.unwrap_or(serde_json::Value::Null),
                )
                .ok()
                .flatten(),
                asset_id: self.asset_id,
                preview_text: self.preview_text,
                created_at: rfc3339_timestamp(self.created_at),
            }
        }
    }

    // -----------------------------------------------------------------------
    // PostgreSQL timeline repository
    // -----------------------------------------------------------------------

    pub struct PostgresTimelineRepository {
        pool: sqlx::PgPool,
    }

    impl PostgresTimelineRepository {
        pub fn new(pool: sqlx::PgPool) -> Self {
            Self { pool }
        }
    }

    #[async_trait]
    impl TimelineRepository for PostgresTimelineRepository {
        async fn append(
            &self,
            event: &GenerationTimelineEvent,
        ) -> Result<GenerationTimelineEvent, GenerationsError> {
            sqlx::query(
                r#"
                INSERT INTO generation_timeline_event (id, generation_id, tenant_id, event_type, message, payload, created_at)
                VALUES (
                    COALESCE($1, 'gen-timeline-' || gen_random_uuid()::text),
                    $2,
                    (SELECT tenant_id FROM generation_record WHERE id = $2),
                    $3, $4, $5, CURRENT_TIMESTAMP
                )
                ON CONFLICT (id) DO NOTHING
                "#,
            )
            .bind(&event.id)
            .bind(&event.generation_id)
            .bind(&event.event_type)
            .bind(&event.message)
            .bind(&event.payload)
            .execute(&self.pool)
            .await?;

            Ok(event.clone())
        }

        async fn list(
            &self,
            params: ListTimelineParams,
        ) -> Result<(Vec<GenerationTimelineEvent>, Option<String>, bool), GenerationsError>
        {
            let page_size = params.page_size.unwrap_or(50).min(200);
            let rows = sqlx::query_as::<_, TimelineEventRow>(
                r#"
                SELECT id, generation_id, event_type, message, payload, created_at
                FROM generation_timeline_event
                WHERE generation_id = $1
                ORDER BY created_at ASC
                LIMIT $2
                "#,
            )
            .bind(&params.generation_id)
            .bind(page_size + 1)
            .fetch_all(&self.pool)
            .await?;

            let has_more = rows.len() > page_size as usize;
            let items: Vec<GenerationTimelineEvent> = rows
                .into_iter()
                .take(page_size as usize)
                .map(|r| r.into_event())
                .collect();

            let next_cursor = if has_more {
                items.last().map(|r| r.id.clone())
            } else {
                None
            };

            Ok((items, next_cursor, has_more))
        }
    }

    #[derive(sqlx::FromRow)]
    struct TimelineEventRow {
        id: String,
        generation_id: String,
        event_type: String,
        message: Option<String>,
        payload: Option<serde_json::Value>,
        created_at: sqlx::types::time::OffsetDateTime,
    }

    impl TimelineEventRow {
        fn into_event(self) -> GenerationTimelineEvent {
            GenerationTimelineEvent {
                id: self.id,
                generation_id: self.generation_id,
                event_type: self.event_type,
                message: self.message,
                payload: self.payload,
                created_at: rfc3339_timestamp(self.created_at),
            }
        }
    }

    /// Renders a baseline `TIMESTAMPTZ` column as the RFC 3339 text the
    /// generation domain models carry. The row structs cannot bind `String`
    /// directly: Postgres reports the column as TIMESTAMPTZ and sqlx (with the
    /// `time` feature) only decodes that into `time::OffsetDateTime`.
    fn rfc3339_timestamp(value: sqlx::types::time::OffsetDateTime) -> String {
        chrono::DateTime::from_timestamp(value.unix_timestamp(), value.nanosecond() % 1_000_000_000)
            .map(|datetime| datetime.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .unwrap_or_else(|| value.to_string())
    }

    // -----------------------------------------------------------------------
    // PostgreSQL usage recorder (billing facts)
    // -----------------------------------------------------------------------

    /// Persists metering facts for billing: a `generation.usage.recorded`
    /// timeline event plus a `generation.usage.recorded` outbox event that
    /// downstream billing consumers drain.
    pub struct PostgresGenerationUsageRecorder {
        pool: sqlx::PgPool,
    }

    impl PostgresGenerationUsageRecorder {
        pub fn new(pool: sqlx::PgPool) -> Self {
            Self { pool }
        }
    }

    #[async_trait]
    impl GenerationUsagePort for PostgresGenerationUsageRecorder {
        async fn record_usage(&self, fact: &GenerationUsageFact) -> Result<(), GenerationsError> {
            let usage = &fact.usage;
            let payload = serde_json::json!({
                "generationId": fact.generation_id,
                "tenantId": fact.tenant_id,
                "userId": fact.user_id,
                "modality": fact.modality,
                "operationType": fact.operation_type,
                "source": fact.source.as_str(),
                "vendor": usage.vendor,
                "model": usage.model,
                "imageCount": usage.image_count,
                "videoSeconds": usage.video_seconds,
                "audioSeconds": usage.audio_seconds,
                "inputTokens": usage.input_tokens,
                "outputTokens": usage.output_tokens,
                "raw": usage.raw,
            });
            let fact_id = uuid::Uuid::new_v4().to_string();

            sqlx::query(
                r#"
                INSERT INTO generation_timeline_event (id, generation_id, tenant_id, event_type, message, payload)
                VALUES ($1, $2, $3, 'generation.usage.recorded', $4, $5)
                "#,
            )
            .bind(format!("{id}:usage", id = fact.generation_id))
            .bind(&fact.generation_id)
            .bind(&fact.tenant_id)
            .bind(format!(
                "usage recorded: vendor={vendor}, images={images}, videoSeconds={video}, audioSeconds={audio}",
                vendor = usage.vendor,
                images = usage.image_count,
                video = usage.video_seconds,
                audio = usage.audio_seconds
            ))
            .bind(&payload)
            .execute(&self.pool)
            .await?;

            sqlx::query(
                r#"
                INSERT INTO generation_outbox_event (id, tenant_id, aggregate_type, aggregate_id, event_type, payload)
                VALUES ($1, $2, 'generation', $3, 'generation.usage.recorded', $4)
                "#,
            )
            .bind(fact_id)
            .bind(&fact.tenant_id)
            .bind(&fact.generation_id)
            .bind(&payload)
            .execute(&self.pool)
            .await?;

            Ok(())
        }
    }

    // -----------------------------------------------------------------------
    // Asset catalog port
    // -----------------------------------------------------------------------
    // Production wiring uses `sdkwork_generations_delivery_adapter::CloudRouterGenerationAssetPort`
    // (caller-scoped `POST /app/v3/api/assets`). The no-op below only keeps the
    // repository module self-contained for tests that do not install a catalog.
}

/// Canonical Web Module definition for this application
/// (API_ASSEMBLY_SPEC §4.1.1): the complete HTTP surface — every route,
/// manifest, and OpenAPI document of this owner — as one installable module.
pub async fn web_module() -> Result<WebModule, String> {
    Ok(WebModule::from_contribution(assemble_api_router().await?))
}

/// Same as [`web_module`] but composed on a process-shared database pool
/// (platform gateways, API_ASSEMBLY_SPEC §4.1.1).
pub async fn web_module_with_pool(pool: DatabasePool) -> Result<WebModule, String> {
    Ok(WebModule::from_contribution(
        assemble_api_router_with_pool(pool).await?,
    ))
}

/// Same as [`web_module_with_pool`] but with the host's credit estimator wired
/// into `POST /app/v3/api/generations/pricing/estimate`.
pub async fn web_module_with_pool_and_pricing(
    pool: DatabasePool,
    pricing_port: Option<Arc<dyn GenerationPricingPort>>,
) -> Result<WebModule, String> {
    Ok(WebModule::from_contribution(
        assemble_api_router_with_pool_and_pricing(pool, pricing_port).await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_api_manifest_matches_authored_openapi_inventory() {
        let manifest = build_route_manifest();
        let documents = openapi_documents().expect("authored OpenAPI documents parse");
        let manifest_inventory = manifest
            .routes()
            .iter()
            .map(|route| (method_name(route.method), route.path, route.operation_id))
            .collect::<std::collections::BTreeSet<_>>();
        let openapi_inventory = documents
            .iter()
            .flat_map(|document| {
                document["paths"]
                    .as_object()
                    .into_iter()
                    .flat_map(|paths| paths.iter())
                    .flat_map(|(path, item)| {
                        item.as_object().into_iter().flat_map(move |operations| {
                            operations.iter().filter_map(move |(method, operation)| {
                                operation["operationId"].as_str().map(|operation_id| {
                                    (method.as_str(), path.as_str(), operation_id)
                                })
                            })
                        })
                    })
            })
            .collect::<std::collections::BTreeSet<_>>();
        let missing = openapi_inventory
            .difference(&manifest_inventory)
            .cloned()
            .collect::<Vec<_>>();
        let extra = manifest_inventory
            .difference(&openapi_inventory)
            .cloned()
            .collect::<Vec<_>>();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "generations API inventory drift; missing={missing:?}; extra={extra:?}"
        );
    }

    fn method_name(method: sdkwork_web_core::HttpMethod) -> &'static str {
        match method {
            sdkwork_web_core::HttpMethod::Delete => "delete",
            sdkwork_web_core::HttpMethod::Get => "get",
            sdkwork_web_core::HttpMethod::Patch => "patch",
            sdkwork_web_core::HttpMethod::Post => "post",
            sdkwork_web_core::HttpMethod::Put => "put",
        }
    }
}
