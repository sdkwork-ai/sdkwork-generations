//! Image and video generation lifecycle regression tests.
//!
//! These exercise the service create → dispatch → persist → refresh chain
//! against in-memory ports and scripted providers, pinning the contract that
//! async vendor tasks (Kling, Vidu, Volcengine, Veo, nano-banana) reach a
//! terminal state through the refresh path and that the resolved vendor
//! persisted at dispatch routes the polling.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::config::GenerationsConfig;
use crate::context::GenerationsRequestContext;
use crate::domain::delivery::{GenerationDeliveryMode, GenerationDeliverySnapshot};
use crate::domain::models::{
    CreateGenerationCommandRequest, FavoriteGenerationRequest, GenerationModality,
    GenerationRecord, GenerationResult, GenerationStatus, GenerationTimelineEvent,
    SaveGenerationResultToAssetsRequest,
};
use crate::error::GenerationsError;
use crate::ports::{
    AssetPort, CreateGenerationParams, GenerationDeliveryFuture, GenerationDeliveryResolveRequest,
    GenerationDeliveryResolver, GenerationDispatchOutcome, GenerationOwnerScope,
    GenerationProvider, GenerationRepository, GenerationResultRepository, GenerationUsageFact,
    GenerationUsagePort, ListGenerationsParams, ListResultsParams, ListTimelineParams,
    TimelineRepository, UpdateGenerationProviderStateParams,
};
use crate::service::GenerationsService;

// ---------------------------------------------------------------------------
// In-memory ports
// ---------------------------------------------------------------------------

#[derive(Default)]
struct InMemoryGenerationRepository {
    records: Mutex<std::collections::HashMap<String, GenerationRecord>>,
    sequence: Mutex<i64>,
    delivery: Mutex<std::collections::HashMap<String, GenerationDeliverySnapshot>>,
}

impl InMemoryGenerationRepository {
    fn next_id(&self) -> String {
        let mut sequence = self.sequence.lock().unwrap();
        *sequence += 1;
        format!("gen-{sequence}")
    }
}

#[async_trait]
impl GenerationRepository for InMemoryGenerationRepository {
    async fn reserve_creation(
        &self,
        scope: &GenerationOwnerScope,
        _key: &str,
        fingerprint: &str,
        _modality: &str,
        _operation_type: &str,
    ) -> Result<crate::ports::CreationReservation, GenerationsError> {
        let created = self
            .create(CreateGenerationParams {
                tenant_id: scope.tenant_id.clone(),
                user_id: scope.user_id.clone(),
                organization_id: scope.organization_id.clone(),
                conversation_id: None,
                modality: "image".to_owned(),
                operation_type: "text_to_image".to_owned(),
                source_provider: None,
                source_job_id: None,
                prompt_preview: Some(fingerprint.to_owned()),
                metadata: serde_json::Value::Null,
                input_asset_ids: Vec::new(),
            })
            .await?;
        Ok(crate::ports::CreationReservation::Create { id: created.id })
    }

    async fn create(
        &self,
        params: CreateGenerationParams,
    ) -> Result<GenerationRecord, GenerationsError> {
        let id = self.next_id();
        let record = GenerationRecord {
            id: id.clone(),
            tenant_id: params.tenant_id,
            organization_id: params.organization_id,
            conversation_id: params.conversation_id,
            user_id: params.user_id,
            modality: GenerationModality::parse(&params.modality)
                .unwrap_or(GenerationModality::Image),
            operation_type: params.operation_type,
            source_provider: params.source_provider,
            source_job_id: params.source_job_id,
            prompt_preview: params.prompt_preview,
            status: GenerationStatus::Queued,
            favorite: false,
            result_count: 0,
            created_at: "2026-09-12T00:00:00+00:00".to_string(),
            updated_at: "2026-09-12T00:00:00+00:00".to_string(),
        };
        self.records.lock().unwrap().insert(id, record.clone());
        Ok(record)
    }

    async fn get_for_owner(
        &self,
        scope: &GenerationOwnerScope,
        id: &str,
    ) -> Result<Option<GenerationRecord>, GenerationsError> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(id)
            .filter(|record| record.tenant_id == scope.tenant_id && record.user_id == scope.user_id)
            .cloned())
    }

    async fn list(
        &self,
        scope: &GenerationOwnerScope,
        params: ListGenerationsParams,
    ) -> Result<(Vec<GenerationRecord>, Option<String>, bool), GenerationsError> {
        // The in-memory double mirrors the Postgres filter semantics so the
        // lifecycle tests exercise the same owner-scoped list contract.
        let cursor = params.cursor.as_deref().map(|token| {
            token
                .split_once('|')
                .map(|(created_at, id)| (created_at.to_owned(), id.to_owned()))
        });
        let records = self.records.lock().unwrap();
        let mut items: Vec<GenerationRecord> = records
            .values()
            .filter(|record| record.tenant_id == scope.tenant_id && record.user_id == scope.user_id)
            .filter(|record| {
                params
                    .conversation_id
                    .as_deref()
                    .map(|key| record.conversation_id.as_deref() == Some(key))
                    .unwrap_or(true)
            })
            .filter(|record| {
                params
                    .status
                    .as_deref()
                    .map(|status| record.status.to_string() == status)
                    .unwrap_or(true)
            })
            .filter(|record| {
                params
                    .modality
                    .as_deref()
                    .map(|modality| record.modality.to_string() == modality)
                    .unwrap_or(true)
            })
            .filter(|record| {
                params
                    .operation_type
                    .as_deref()
                    .map(|operation| record.operation_type == operation)
                    .unwrap_or(true)
            })
            .filter(|record| {
                params
                    .q
                    .as_deref()
                    .map(|needle| {
                        record
                            .prompt_preview
                            .as_deref()
                            .map(|preview| {
                                preview
                                    .to_lowercase()
                                    .contains(&needle.trim().to_lowercase())
                            })
                            .unwrap_or(false)
                    })
                    .unwrap_or(true)
            })
            .filter(|record| match cursor.as_ref() {
                Some(Some((created_at, id))) => {
                    record.created_at.as_str() < created_at.as_str()
                        || (record.created_at == *created_at && record.id < *id)
                }
                _ => true,
            })
            .cloned()
            .collect();
        items.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        Ok((items, None, false))
    }

    async fn list_pending_for_reconciliation(
        &self,
        limit: i64,
    ) -> Result<Vec<GenerationRecord>, GenerationsError> {
        let records = self.records.lock().unwrap();
        let mut items: Vec<GenerationRecord> = records
            .values()
            .filter(|record| {
                !matches!(
                    record.status,
                    GenerationStatus::Succeeded
                        | GenerationStatus::Failed
                        | GenerationStatus::Canceled
                )
            })
            .cloned()
            .collect();
        items.sort_by(|left, right| {
            left.updated_at
                .cmp(&right.updated_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        items.truncate(limit.max(0) as usize);
        Ok(items)
    }

    async fn cancel(
        &self,
        scope: &GenerationOwnerScope,
        id: &str,
        _reason: Option<&str>,
    ) -> Result<Option<GenerationRecord>, GenerationsError> {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(id) else {
            return Ok(None);
        };
        if record.tenant_id != scope.tenant_id || record.user_id != scope.user_id {
            return Ok(None);
        }
        record.status = GenerationStatus::Canceled;
        Ok(Some(record.clone()))
    }

    async fn retry(
        &self,
        scope: &GenerationOwnerScope,
        id: &str,
        _reason: Option<&str>,
    ) -> Result<Option<GenerationRecord>, GenerationsError> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(id)
            .filter(|record| record.tenant_id == scope.tenant_id && record.user_id == scope.user_id)
            .cloned())
    }

    async fn set_favorite(
        &self,
        scope: &GenerationOwnerScope,
        id: &str,
        favorite: bool,
    ) -> Result<Option<GenerationRecord>, GenerationsError> {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(id) else {
            return Ok(None);
        };
        if record.tenant_id != scope.tenant_id || record.user_id != scope.user_id {
            return Ok(None);
        }
        record.favorite = favorite;
        Ok(Some(record.clone()))
    }

    async fn update_provider_state(
        &self,
        params: UpdateGenerationProviderStateParams,
    ) -> Result<Option<GenerationRecord>, GenerationsError> {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records.get_mut(&params.id) else {
            return Ok(None);
        };
        if let Some(status) = params.status.as_deref() {
            if let Some(status) = GenerationStatus::parse(status) {
                record.status = status;
            }
        }
        if params.source_job_id.is_some() {
            record.source_job_id = params.source_job_id.clone();
        }
        if params.source_provider.is_some() {
            record.source_provider = params.source_provider.clone();
        }
        if let Some(result_count) = params.result_count {
            record.result_count = result_count;
        }
        Ok(Some(record.clone()))
    }

    async fn save_delivery_snapshot(
        &self,
        snapshot: &GenerationDeliverySnapshot,
    ) -> Result<(), GenerationsError> {
        self.delivery
            .lock()
            .unwrap()
            .insert(snapshot.generation_id.clone(), snapshot.clone());
        Ok(())
    }

    async fn get_delivery_snapshot(
        &self,
        generation_id: &str,
    ) -> Result<Option<GenerationDeliverySnapshot>, GenerationsError> {
        Ok(self.delivery.lock().unwrap().get(generation_id).cloned())
    }
}

#[derive(Default)]
struct InMemoryResultRepository {
    results: Mutex<Vec<GenerationResult>>,
    batch_calls: std::sync::atomic::AtomicUsize,
}

impl InMemoryResultRepository {
    fn batch_list_calls(&self) -> usize {
        self.batch_calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait]
impl GenerationResultRepository for InMemoryResultRepository {
    async fn create(
        &self,
        result: &GenerationResult,
    ) -> Result<GenerationResult, GenerationsError> {
        self.results.lock().unwrap().push(result.clone());
        Ok(result.clone())
    }

    async fn get(
        &self,
        generation_id: &str,
        result_id: &str,
    ) -> Result<Option<GenerationResult>, GenerationsError> {
        Ok(self
            .results
            .lock()
            .unwrap()
            .iter()
            .find(|result| result.generation_id == generation_id && result.id == result_id)
            .cloned())
    }

    async fn list(
        &self,
        params: ListResultsParams,
    ) -> Result<(Vec<GenerationResult>, Option<String>, bool), GenerationsError> {
        let items = self
            .results
            .lock()
            .unwrap()
            .iter()
            .filter(|result| result.generation_id == params.generation_id)
            .cloned()
            .collect();
        Ok((items, None, false))
    }

    async fn list_for_generations(
        &self,
        generation_ids: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<GenerationResult>>, GenerationsError> {
        self.batch_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let ids: std::collections::HashSet<&str> =
            generation_ids.iter().map(String::as_str).collect();
        let mut grouped: std::collections::HashMap<String, Vec<GenerationResult>> =
            std::collections::HashMap::new();
        for result in self
            .results
            .lock()
            .unwrap()
            .iter()
            .filter(|result| ids.contains(result.generation_id.as_str()))
        {
            grouped
                .entry(result.generation_id.clone())
                .or_default()
                .push(result.clone());
        }
        Ok(grouped)
    }

    async fn update(
        &self,
        result: &GenerationResult,
    ) -> Result<GenerationResult, GenerationsError> {
        // Mirror the Postgres double: the stored row is replaced, so a saved
        // `assetId` survives the read the next request performs.
        let mut results = self.results.lock().unwrap();
        if let Some(stored) = results
            .iter_mut()
            .find(|stored| stored.generation_id == result.generation_id && stored.id == result.id)
        {
            *stored = result.clone();
        }
        Ok(result.clone())
    }
}

#[derive(Default)]
struct InMemoryTimelineRepository {
    events: Mutex<Vec<GenerationTimelineEvent>>,
}

#[async_trait]
impl TimelineRepository for InMemoryTimelineRepository {
    async fn append(
        &self,
        event: &GenerationTimelineEvent,
    ) -> Result<GenerationTimelineEvent, GenerationsError> {
        self.events.lock().unwrap().push(event.clone());
        Ok(event.clone())
    }

    async fn list(
        &self,
        params: ListTimelineParams,
    ) -> Result<(Vec<GenerationTimelineEvent>, Option<String>, bool), GenerationsError> {
        let items = self
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| event.generation_id == params.generation_id)
            .cloned()
            .collect();
        Ok((items, None, false))
    }
}

#[derive(Default)]
struct RecordingUsagePort {
    facts: Mutex<Vec<GenerationUsageFact>>,
}

#[async_trait]
impl GenerationUsagePort for RecordingUsagePort {
    async fn record_usage(&self, fact: &GenerationUsageFact) -> Result<(), GenerationsError> {
        self.facts.lock().unwrap().push(fact.clone());
        Ok(())
    }
}

struct NoopAssetPort;

#[async_trait]
impl AssetPort for NoopAssetPort {
    async fn save_generation_result(
        &self,
        _generation: &GenerationRecord,
        _result: &GenerationResult,
        _request: &SaveGenerationResultToAssetsRequest,
        _context: &GenerationsRequestContext,
    ) -> Result<GenerationResult, GenerationsError> {
        Err(GenerationsError::Provider("asset port unused".to_string()))
    }
}

/// Records every save the service asks for and answers a catalog identity, so a
/// test can assert the generation → asset closed loop.
#[derive(Default)]
struct RecordingAssetPort {
    saved: Mutex<Vec<(String, String)>>,
    fail: bool,
}

#[async_trait]
impl AssetPort for RecordingAssetPort {
    async fn save_generation_result(
        &self,
        generation: &GenerationRecord,
        result: &GenerationResult,
        _request: &SaveGenerationResultToAssetsRequest,
        _context: &GenerationsRequestContext,
    ) -> Result<GenerationResult, GenerationsError> {
        if self.fail {
            return Err(GenerationsError::Asset("catalog unavailable".to_string()));
        }
        self.saved
            .lock()
            .unwrap()
            .push((generation.id.clone(), result.id.clone()));
        let mut saved = result.clone();
        saved.asset_id = Some(format!("asset-{}", result.id));
        saved.drive_node_id = Some(format!("node-{}", result.id));
        Ok(saved)
    }
}

// ---------------------------------------------------------------------------
// Scripted provider
// ---------------------------------------------------------------------------

/// Dispatch behaviors a test can script. Every behavior builds its outcome
/// from the record the service passes in, mirroring how the real adapters
/// carry the resolved vendor and task id onto the record.
enum DispatchBehavior {
    /// Pend on a vendor task, persisting the resolved vendor like the real
    /// adapters do via `with_resolved_vendor`.
    PendOnTask {
        vendor: &'static str,
        task_id: &'static str,
    },
    /// Complete immediately with a single image result.
    CompleteWithImage { url: &'static str },
    /// Fail the dispatch with a provider error.
    Fail { message: &'static str },
}

enum RetrievalBehavior {
    CompleteWithVideo { url: &'static str },
    CompleteWithImage { url: &'static str },
    StillRunning,
}

#[derive(Clone)]
struct ScriptedProvider {
    inner: Arc<ScriptedProviderInner>,
}

struct ScriptedProviderInner {
    provider_modality: GenerationModality,
    provider_vendor: &'static str,
    dispatch_queue: Mutex<Vec<DispatchBehavior>>,
    retrieval_queue: Mutex<Vec<RetrievalBehavior>>,
    retrieved_records: Mutex<Vec<GenerationRecord>>,
}

impl ScriptedProvider {
    fn new(
        provider_modality: GenerationModality,
        provider_vendor: &'static str,
        dispatch_queue: Vec<DispatchBehavior>,
        retrieval_queue: Vec<RetrievalBehavior>,
    ) -> Self {
        Self {
            inner: Arc::new(ScriptedProviderInner {
                provider_modality,
                provider_vendor,
                dispatch_queue: Mutex::new(dispatch_queue),
                retrieval_queue: Mutex::new(retrieval_queue),
                retrieved_records: Mutex::new(Vec::new()),
            }),
        }
    }

    fn retrieved_vendor_values(&self) -> Vec<Option<String>> {
        self.inner
            .retrieved_records
            .lock()
            .unwrap()
            .iter()
            .map(|record| record.source_provider.clone())
            .collect()
    }
}

fn media_resource(
    kind: &str,
    content_type: &str,
    url: &str,
    duration_ms: Option<i64>,
) -> crate::domain::models::MediaResource {
    crate::domain::models::MediaResource {
        media_resource_id: None,
        kind: Some(kind.to_string()),
        source: Some("generated".to_string()),
        url: Some(url.to_string()),
        public_url: Some(url.to_string()),
        uri: Some(url.to_string()),
        media_type: Some(kind.to_string()),
        content_type: Some(content_type.to_string()),
        width: None,
        height: None,
        duration_ms,
        size_bytes: None,
        checksum_sha256: None,
        metadata: None,
        expires_at: None,
    }
}

fn terminal_outcome(
    record: &GenerationRecord,
    result_type: &str,
    url: &str,
    duration_ms: Option<i64>,
) -> GenerationDispatchOutcome {
    let mut succeeded = record.clone();
    succeeded.status = GenerationStatus::Succeeded;
    succeeded.result_count = 1;
    let (kind, content_type) = if result_type == "video" {
        ("video", "video/mp4")
    } else {
        ("image", "image/png")
    };
    let result = GenerationResult {
        id: format!("{}:{result_type}-1", record.id),
        generation_id: record.id.clone(),
        result_type: result_type.to_string(),
        drive_space_id: None,
        drive_node_id: None,
        drive_uri: None,
        resource_snapshot: Some(media_resource(kind, content_type, url, duration_ms)),
        asset_id: None,
        preview_text: record.prompt_preview.clone(),
        created_at: "2026-09-12T00:02:00+00:00".to_string(),
    };
    GenerationDispatchOutcome {
        record: succeeded,
        results: vec![result],
        timeline_events: Vec::new(),
        usage: None,
    }
}

#[async_trait]
impl GenerationProvider for ScriptedProvider {
    fn modality(&self) -> GenerationModality {
        match self.inner.provider_modality {
            GenerationModality::Image => GenerationModality::Image,
            GenerationModality::Video => GenerationModality::Video,
            GenerationModality::Music => GenerationModality::Music,
            GenerationModality::Audio => GenerationModality::Audio,
            GenerationModality::Sfx => GenerationModality::Sfx,
            GenerationModality::Voice => GenerationModality::Voice,
        }
    }

    fn operation_types(&self) -> Vec<&str> {
        vec![
            "text_to_image",
            "image_edit",
            "text_to_video",
            "image_to_video",
        ]
    }

    fn vendor(&self) -> &'static str {
        self.inner.provider_vendor
    }

    async fn dispatch(
        &self,
        record: &GenerationRecord,
        _command: &CreateGenerationCommandRequest,
        _context: &GenerationsRequestContext,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        let behavior = self
            .inner
            .dispatch_queue
            .lock()
            .unwrap()
            .pop()
            .ok_or_else(|| {
                GenerationsError::Provider("no scripted dispatch behavior".to_string())
            })?;
        match behavior {
            DispatchBehavior::PendOnTask { vendor, task_id } => {
                let mut pending = record.clone();
                pending.status = GenerationStatus::Running;
                pending.source_provider = Some(vendor.to_string());
                pending.source_job_id = Some(task_id.to_string());
                Ok(GenerationDispatchOutcome::from_record(pending))
            }
            DispatchBehavior::CompleteWithImage { url } => {
                Ok(terminal_outcome(record, "image", url, None))
            }
            DispatchBehavior::Fail { message } => {
                Err(GenerationsError::Provider(message.to_string()))
            }
        }
    }

    async fn retrieve(
        &self,
        record: &GenerationRecord,
        _context: &GenerationsRequestContext,
    ) -> Result<Option<GenerationDispatchOutcome>, GenerationsError> {
        self.inner
            .retrieved_records
            .lock()
            .unwrap()
            .push(record.clone());
        let behavior = self.inner.retrieval_queue.lock().unwrap().pop();
        Ok(behavior.map(|behavior| match behavior {
            RetrievalBehavior::CompleteWithVideo { url } => {
                terminal_outcome(record, "video", url, Some(8000))
            }
            RetrievalBehavior::CompleteWithImage { url } => {
                terminal_outcome(record, "image", url, None)
            }
            RetrievalBehavior::StillRunning => {
                let mut pending = record.clone();
                pending.status = GenerationStatus::Running;
                GenerationDispatchOutcome::from_record(pending)
            }
        }))
    }
}

fn command(model: &str) -> CreateGenerationCommandRequest {
    CreateGenerationCommandRequest {
        tenant_id: "tenant-1".to_string(),
        organization_id: None,
        prompt: "a cinematic plateau".to_string(),
        model: Some(model.to_string()),
        input_asset_ids: None,
        parameters: None,
        conversation_id: None,
    }
}

fn context() -> GenerationsRequestContext {
    GenerationsRequestContext::from_parts(
        "tenant-1".to_string(),
        "user-1".to_string(),
        "trace-1".to_string(),
    )
}

fn other_user_context() -> GenerationsRequestContext {
    GenerationsRequestContext::from_parts(
        "tenant-1".to_string(),
        "user-2".to_string(),
        "trace-2".to_string(),
    )
}

fn owner() -> GenerationOwnerScope {
    GenerationOwnerScope {
        tenant_id: "tenant-1".to_string(),
        user_id: "user-1".to_string(),
        organization_id: None,
    }
}

fn service_state(
    providers: Vec<Box<dyn GenerationProvider>>,
) -> crate::service::GenerationsServiceState {
    crate::service::GenerationsServiceState::new(
        Arc::new(InMemoryGenerationRepository::default()),
        Arc::new(InMemoryResultRepository::default()),
        Arc::new(InMemoryTimelineRepository::default()),
        Arc::new(GenerationsConfig::default()),
        Arc::new(providers),
        Arc::new(NoopAssetPort),
        Arc::new(RecordingUsagePort::default()),
    )
}

fn service_state_with_asset_port(
    providers: Vec<Box<dyn GenerationProvider>>,
    asset_port: Arc<dyn AssetPort>,
) -> crate::service::GenerationsServiceState {
    // Auto-save is opt-in: these tests exercise the enabled path (a caller
    // whose storage policy resolved to `to_drive`).
    let mut config = GenerationsConfig::default();
    config.auto_save_to_assets = true;
    crate::service::GenerationsServiceState::new(
        Arc::new(InMemoryGenerationRepository::default()),
        Arc::new(InMemoryResultRepository::default()),
        Arc::new(InMemoryTimelineRepository::default()),
        Arc::new(config),
        Arc::new(providers),
        asset_port,
        Arc::new(RecordingUsagePort::default()),
    )
    .with_delivery_resolver(Arc::new(AlwaysToDriveDeliveryResolver))
}

/// Storage policy for a caller that purchased the storage capability and
/// enabled auto-save: the storage center resolves `to_drive`.
struct AlwaysToDriveDeliveryResolver;

impl GenerationDeliveryResolver for AlwaysToDriveDeliveryResolver {
    fn resolve<'a>(
        &'a self,
        request: GenerationDeliveryResolveRequest,
    ) -> GenerationDeliveryFuture<'a, GenerationDeliverySnapshot> {
        Box::pin(async move {
            let mut snapshot = GenerationDeliverySnapshot::remote_only_default(
                request.generation_id,
                request.tenant_id,
                request.organization_id,
                request.user_id,
                request.media_kind,
                request.vendor_code,
            );
            snapshot.delivery_mode = GenerationDeliveryMode::ToDrive;
            snapshot.vendor_asset_ttl_seconds = Some(3_600);
            Ok(snapshot)
        })
    }
}

// ---------------------------------------------------------------------------
// Asset catalog closed loop
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_succeeded_generation_is_saved_into_the_asset_catalog() {
    let openai = ScriptedProvider::new(
        GenerationModality::Image,
        "openai",
        vec![DispatchBehavior::CompleteWithImage {
            url: "https://cdn.example/openai-image.png",
        }],
        vec![],
    );
    let asset_port = Arc::new(RecordingAssetPort::default());
    let state = service_state_with_asset_port(vec![Box::new(openai)], asset_port.clone());

    let response = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &command("openai/gpt-image-2"),
    )
    .await
    .expect("generation succeeds");

    let saved = asset_port.saved.lock().unwrap().clone();
    assert_eq!(
        saved,
        vec![(
            response.generation.id.clone(),
            results_of(&state, &response.generation.id).await[0]
                .id
                .clone()
        )],
        "every produced result is offered to the catalog exactly once"
    );
    let results = results_of(&state, &response.generation.id).await;
    let expected_asset = format!("asset-{}", results[0].id);
    assert_eq!(
        results[0].asset_id.as_deref(),
        Some(expected_asset.as_str()),
        "the persisted result carries the catalog identity"
    );
}

#[tokio::test]
async fn an_auto_save_failure_does_not_fail_the_generation() {
    let openai = ScriptedProvider::new(
        GenerationModality::Image,
        "openai",
        vec![DispatchBehavior::CompleteWithImage {
            url: "https://cdn.example/openai-image.png",
        }],
        vec![],
    );
    let state = service_state_with_asset_port(
        vec![Box::new(openai)],
        Arc::new(RecordingAssetPort {
            fail: true,
            ..Default::default()
        }),
    );

    let response = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &command("openai/gpt-image-2"),
    )
    .await
    .expect("a catalog outage must not fail the generation");

    assert_eq!(response.generation.status, GenerationStatus::Succeeded);
    let results = results_of(&state, &response.generation.id).await;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].asset_id, None, "the result stays unsaved");
}

#[tokio::test]
async fn a_pending_generation_is_saved_when_the_refresh_completes_it() {
    let openai = ScriptedProvider::new(
        GenerationModality::Image,
        "openai",
        vec![DispatchBehavior::PendOnTask {
            vendor: "openai",
            task_id: "task-77",
        }],
        vec![RetrievalBehavior::CompleteWithImage {
            url: "https://cdn.example/openai-image.png",
        }],
    );
    let asset_port = Arc::new(RecordingAssetPort::default());
    let state = service_state_with_asset_port(vec![Box::new(openai)], asset_port.clone());

    let created = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &command("openai/gpt-image-2"),
    )
    .await
    .expect("pending generation is created");
    assert!(
        asset_port.saved.lock().unwrap().is_empty(),
        "a running task has nothing to save yet"
    );

    let refreshed = GenerationsService::get_generation(&state, &context(), &created.generation.id)
        .await
        .expect("refreshed generation");
    assert_eq!(refreshed.status, GenerationStatus::Succeeded);
    assert_eq!(
        asset_port.saved.lock().unwrap().len(),
        1,
        "the refresh that completes the task saves its result"
    );
}

#[tokio::test]
async fn remote_only_generation_is_not_auto_saved_and_manual_save_creates_the_asset_record() {
    let openai = ScriptedProvider::new(
        GenerationModality::Image,
        "openai",
        vec![DispatchBehavior::CompleteWithImage {
            url: "https://cdn.example/provider-url.png",
        }],
        vec![],
    );
    let asset_port = Arc::new(RecordingAssetPort::default());
    // The deployment permits auto-save, but the per-generation storage policy
    // stayed remote_only (no storage capability / auto-save not enabled).
    let mut config = GenerationsConfig::default();
    config.auto_save_to_assets = true;
    let state = crate::service::GenerationsServiceState::new(
        Arc::new(InMemoryGenerationRepository::default()),
        Arc::new(InMemoryResultRepository::default()),
        Arc::new(InMemoryTimelineRepository::default()),
        Arc::new(config),
        Arc::new(vec![Box::new(openai)]),
        asset_port.clone(),
        Arc::new(RecordingUsagePort::default()),
    );

    let created = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &command("openai/gpt-image-2"),
    )
    .await
    .expect("generation succeeds");
    assert_eq!(created.generation.status, GenerationStatus::Succeeded);
    assert!(
        asset_port.saved.lock().unwrap().is_empty(),
        "remote_only keeps the provider URL only; nothing is saved automatically"
    );

    let results = results_of(&state, &created.generation.id).await;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].asset_id, None);
    assert!(results[0]
        .resource_snapshot
        .as_ref()
        .and_then(|media| media.url.as_deref())
        .is_some());

    let saved = GenerationsService::save_to_assets(
        &state,
        &context(),
        &created.generation.id,
        &results[0].id,
        &SaveGenerationResultToAssetsRequest {
            tenant_id: "tenant-1".to_string(),
            collection_id: None,
            title: None,
            tags: None,
        },
    )
    .await
    .expect("manual save creates the asset record");
    assert!(saved.asset_id.is_some());
    assert_eq!(asset_port.saved.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn auto_save_skips_a_result_that_already_has_an_asset() {
    let openai = ScriptedProvider::new(
        GenerationModality::Image,
        "openai",
        vec![DispatchBehavior::CompleteWithImage {
            url: "https://cdn.example/openai-image.png",
        }],
        vec![],
    );
    let asset_port = Arc::new(RecordingAssetPort::default());
    let state = service_state_with_asset_port(vec![Box::new(openai)], asset_port.clone());

    let response = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &command("openai/gpt-image-2"),
    )
    .await
    .expect("generation succeeds");
    assert_eq!(asset_port.saved.lock().unwrap().len(), 1);

    GenerationsService::auto_save_results(&state, &context(), &response.generation).await;
    assert_eq!(
        asset_port.saved.lock().unwrap().len(),
        1,
        "a second auto-save pass is idempotent"
    );
}

async fn results_of(
    state: &crate::service::GenerationsServiceState,
    generation_id: &str,
) -> Vec<GenerationResult> {
    state
        .result_repository()
        .list(ListResultsParams {
            generation_id: generation_id.to_owned(),
            cursor: None,
            page_size: Some(20),
        })
        .await
        .expect("results listed")
        .0
}

// ---------------------------------------------------------------------------
// Image lifecycle
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sync_image_dispatch_completes_without_refresh() {
    let openai = ScriptedProvider::new(
        GenerationModality::Image,
        "openai",
        vec![DispatchBehavior::CompleteWithImage {
            url: "https://cdn.example/openai-image.png",
        }],
        vec![],
    );
    let state = service_state(vec![Box::new(openai)]);

    let response = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &command("openai/gpt-image-2"),
    )
    .await
    .expect("sync image generation succeeds");

    assert_eq!(response.generation.status, GenerationStatus::Succeeded);
    assert_eq!(
        response.generation.source_provider.as_deref(),
        Some("openai"),
        "sync vendors keep the dispatching vendor"
    );
    let results = state
        .result_repository()
        .list(ListResultsParams {
            generation_id: response.generation.id.clone(),
            cursor: None,
            page_size: Some(20),
        })
        .await
        .expect("results listed")
        .0;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].result_type, "image");
}

#[tokio::test]
async fn async_image_task_refresh_reaches_the_aggregate_adapter_that_dispatched() {
    // The production registry holds one aggregate adapter per modality, and
    // `vendor()` reports only the modality default (`ModalityDefaultVendors`).
    // Here the command resolves the nano-banana surface, so the vendor
    // persisted at dispatch ("nano-banana") deliberately differs from the
    // adapter's own vendor ("openai"). The refresh must still reach that
    // adapter: it owns the vendor dispatch internally and reads the vendor
    // back off the record.
    let openai = ScriptedProvider::new(
        GenerationModality::Image,
        "openai",
        vec![DispatchBehavior::PendOnTask {
            vendor: "nano-banana",
            task_id: "nano-task-1",
        }],
        vec![RetrievalBehavior::CompleteWithImage {
            url: "https://cdn.example/nano-banana-image.png",
        }],
    );
    let state = service_state(vec![Box::new(openai.clone())]);

    let created = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &command("google/gemini-2.5-flash-image"),
    )
    .await
    .expect("dispatch pends");
    assert_eq!(created.generation.status, GenerationStatus::Running);
    assert_eq!(
        created.generation.source_provider.as_deref(),
        Some("nano-banana"),
        "the resolved vendor must be persisted at dispatch time"
    );
    assert_eq!(
        created.generation.source_job_id.as_deref(),
        Some("nano-task-1")
    );

    let refreshed = GenerationsService::get_generation(&state, &context(), &created.generation.id)
        .await
        .expect("refresh reaches the vendor surface");
    assert_eq!(refreshed.status, GenerationStatus::Succeeded);
    assert_eq!(
        openai.retrieved_vendor_values(),
        vec![Some("nano-banana".to_string())],
        "the refresh must reach the adapter that dispatched even though the \
         persisted vendor is not that adapter's own vendor()"
    );
    let results = state
        .result_repository()
        .list(ListResultsParams {
            generation_id: refreshed.id.clone(),
            cursor: None,
            page_size: Some(20),
        })
        .await
        .expect("results listed")
        .0;
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0]
            .resource_snapshot
            .as_ref()
            .unwrap()
            .url
            .as_deref(),
        Some("https://cdn.example/nano-banana-image.png")
    );
}

// ---------------------------------------------------------------------------
// Video lifecycle
// ---------------------------------------------------------------------------

#[tokio::test]
async fn async_video_task_refresh_polls_the_dispatching_adapter_across_pending_reads() {
    // Same aggregate-adapter shape as the image case: one video adapter whose
    // own vendor is the modality default ("openai"), dispatching on the kling
    // surface and persisting "kling".
    let openai = ScriptedProvider::new(
        GenerationModality::Video,
        "openai",
        vec![DispatchBehavior::PendOnTask {
            vendor: "kling",
            task_id: "kling-task-7",
        }],
        // pop() drains from the tail: the first refresh sees the task still
        // running, the second one collects the finished video.
        vec![
            RetrievalBehavior::CompleteWithVideo {
                url: "https://cdn.example/kling-final.mp4",
            },
            RetrievalBehavior::StillRunning,
        ],
    );
    let state = service_state(vec![Box::new(openai.clone())]);

    let created = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Video,
        "text_to_video",
        &command("kling/kling-v2-master"),
    )
    .await
    .expect("dispatch pends");
    assert_eq!(created.generation.status, GenerationStatus::Running);
    assert_eq!(created.generation.source_provider.as_deref(), Some("kling"));
    assert_eq!(
        created.generation.source_job_id.as_deref(),
        Some("kling-task-7")
    );

    // A still-running vendor keeps the record pending across refreshes.
    let pending = GenerationsService::get_generation(&state, &context(), &created.generation.id)
        .await
        .expect("first refresh keeps the task pending");
    assert_eq!(pending.status, GenerationStatus::Running);

    let refreshed = GenerationsService::get_generation(&state, &context(), &created.generation.id)
        .await
        .expect("second refresh collects the finished task");
    assert_eq!(refreshed.status, GenerationStatus::Succeeded);
    assert_eq!(
        openai.retrieved_vendor_values(),
        vec![Some("kling".to_string()), Some("kling".to_string())],
        "every refresh polls the dispatching adapter, carrying the persisted vendor"
    );
    let results = state
        .result_repository()
        .list(ListResultsParams {
            generation_id: refreshed.id.clone(),
            cursor: None,
            page_size: Some(20),
        })
        .await
        .expect("results listed")
        .0;
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0]
            .resource_snapshot
            .as_ref()
            .unwrap()
            .url
            .as_deref(),
        Some("https://cdn.example/kling-final.mp4")
    );
    assert_eq!(
        results[0].resource_snapshot.as_ref().unwrap().duration_ms,
        Some(8000)
    );
}

#[tokio::test]
async fn failed_video_dispatch_persists_failed_record() {
    let volcengine = ScriptedProvider::new(
        GenerationModality::Video,
        "volcengine",
        vec![DispatchBehavior::Fail {
            message: "volcengine task rejected the prompt",
        }],
        vec![],
    );
    let state = service_state(vec![Box::new(volcengine)]);

    let error = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Video,
        "text_to_video",
        &command("volcengine/doubao-seedance-1-0-pro"),
    )
    .await
    .expect_err("provider failure surfaces");
    assert!(error.to_string().contains("volcengine task rejected"));

    let records = state
        .repository()
        .list(
            &owner(),
            ListGenerationsParams {
                cursor: None,
                page_size: Some(10),
                status: None,
                modality: Some("video".to_string()),
                operation_type: None,
                q: None,
                conversation_id: None,
            },
        )
        .await
        .expect("records listed")
        .0;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].status, GenerationStatus::Failed);
}

#[tokio::test]
async fn conversation_grouping_reassembles_one_multi_turn_conversation() {
    // Every command of one multi-turn conversation carries the same
    // `conversationId`; the record list must reassemble exactly that
    // conversation instead of fragmenting into one session per record (the
    // reload bug the creative composer used to ship with).
    let adapter = ScriptedProvider::new(
        GenerationModality::Image,
        "openai",
        vec![
            DispatchBehavior::PendOnTask {
                vendor: "openai",
                task_id: "image-task-1",
            },
            DispatchBehavior::PendOnTask {
                vendor: "openai",
                task_id: "image-task-2",
            },
            DispatchBehavior::PendOnTask {
                vendor: "openai",
                task_id: "image-task-3",
            },
        ],
        vec![],
    );
    let state = service_state(vec![Box::new(adapter)]);

    let mut first = command("google/gemini-2.5-flash-image");
    first.conversation_id = Some("conv-1".to_string());
    let mut second = command("google/gemini-2.5-flash-image");
    second.conversation_id = Some("conv-1".to_string());
    let ungrouped = command("google/gemini-2.5-flash-image");

    let created_first = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &first,
    )
    .await
    .expect("first command pends");
    let created_second = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &second,
    )
    .await
    .expect("second command pends");
    GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &ungrouped,
    )
    .await
    .expect("ungrouped command pends");

    assert_eq!(
        created_first.generation.conversation_id.as_deref(),
        Some("conv-1"),
        "the record echoes the grouping key"
    );

    let conversation_records = state
        .repository()
        .list(
            &owner(),
            ListGenerationsParams {
                cursor: None,
                page_size: Some(10),
                status: None,
                modality: None,
                operation_type: None,
                q: None,
                conversation_id: Some("conv-1".to_string()),
            },
        )
        .await
        .expect("conversation records listed")
        .0;
    assert_eq!(
        conversation_records
            .iter()
            .map(|record| record.id.as_str())
            .collect::<Vec<_>>(),
        vec![
            created_second.generation.id.as_str(),
            created_first.generation.id.as_str()
        ],
        "exactly the two conversation records, newest first"
    );

    let all_records = state
        .repository()
        .list(
            &owner(),
            ListGenerationsParams {
                cursor: None,
                page_size: Some(10),
                status: None,
                modality: None,
                operation_type: None,
                q: None,
                conversation_id: None,
            },
        )
        .await
        .expect("all records listed")
        .0;
    assert_eq!(all_records.len(), 3, "ungrouped records stay standalone");
}

// ---------------------------------------------------------------------------
// Refresh provider resolution
// ---------------------------------------------------------------------------

#[tokio::test]
async fn async_refresh_prefers_the_provider_whose_own_vendor_matches() {
    // A registry that does carry several providers for one modality keeps
    // working: the exact (modality, vendor) match wins over the
    // single-provider fallback, so the poll lands on the surface that owns
    // the task rather than on whichever adapter happens to be first.
    let default_adapter = ScriptedProvider::new(
        GenerationModality::Image,
        "openai",
        vec![DispatchBehavior::PendOnTask {
            vendor: "nano-banana",
            task_id: "nano-task-2",
        }],
        vec![],
    );
    let nano_banana = ScriptedProvider::new(
        GenerationModality::Image,
        "nano-banana",
        vec![],
        vec![RetrievalBehavior::CompleteWithImage {
            url: "https://cdn.example/nano-banana-image-2.png",
        }],
    );
    let state = service_state(vec![
        Box::new(default_adapter.clone()),
        Box::new(nano_banana.clone()),
    ]);

    let created = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &command("google/gemini-2.5-flash-image"),
    )
    .await
    .expect("dispatch pends");
    assert_eq!(
        created.generation.source_provider.as_deref(),
        Some("nano-banana")
    );

    let refreshed = GenerationsService::get_generation(&state, &context(), &created.generation.id)
        .await
        .expect("the exact vendor match polls the matching provider");
    assert_eq!(refreshed.status, GenerationStatus::Succeeded);
    assert_eq!(
        nano_banana.retrieved_vendor_values(),
        vec![Some("nano-banana".to_string())]
    );
    assert!(
        default_adapter.retrieved_vendor_values().is_empty(),
        "the fallback must not be consulted when an exact vendor match exists"
    );
}

#[tokio::test]
async fn list_generations_never_polls_vendors_and_reconciliation_settles_pending_rows() {
    // A page read must have a constant external-call count independent of row
    // count: listing history never contacts a provider. Pending async rows
    // settle through the bounded background reconciliation pass instead.
    let adapter = ScriptedProvider::new(
        GenerationModality::Video,
        "vidu",
        vec![
            DispatchBehavior::PendOnTask {
                vendor: "vidu",
                task_id: "vidu-task-list-refresh-1",
            },
            DispatchBehavior::PendOnTask {
                vendor: "vidu",
                task_id: "vidu-task-list-refresh-2",
            },
        ],
        vec![
            RetrievalBehavior::CompleteWithVideo {
                url: "https://cdn.example/refreshed-from-list-1.mp4",
            },
            RetrievalBehavior::CompleteWithVideo {
                url: "https://cdn.example/refreshed-from-list-2.mp4",
            },
        ],
    );
    let state = service_state(vec![Box::new(adapter.clone())]);

    for _ in 0..2 {
        let created = GenerationsService::create_generation(
            &state,
            &context(),
            GenerationModality::Video,
            "text_to_video",
            &command("vidu/vidu-q1"),
        )
        .await
        .expect("dispatch pends");
        assert_eq!(created.generation.status, GenerationStatus::Running);
    }

    let (listed, _) =
        GenerationsService::list_generations(&state, &context(), all_records_params())
            .await
            .expect("list pending history");
    assert_eq!(listed.len(), 2);
    assert!(listed
        .iter()
        .all(|item| item.generation.status == GenerationStatus::Running));
    assert!(listed
        .iter()
        .all(|item| item.generation.result_count == 0 && item.results.is_empty()));
    assert!(
        adapter.retrieved_vendor_values().is_empty(),
        "a list page with pending rows must not issue per-row provider polls"
    );

    let report = GenerationsService::reconcile_pending_generations(&state, 50)
        .await
        .expect("reconciliation pass");
    assert_eq!(
        (report.scanned, report.settled, report.pending),
        (2, 2, 0),
        "the background pass polls and settles every pending row once"
    );
    assert_eq!(
        adapter.retrieved_vendor_values(),
        vec![Some("vidu".to_string()), Some("vidu".to_string())],
        "reconciliation polls each pending record once"
    );

    let (settled, _) =
        GenerationsService::list_generations(&state, &context(), all_records_params())
            .await
            .expect("list settled history");
    assert!(settled
        .iter()
        .all(|item| item.generation.status == GenerationStatus::Succeeded));
    assert!(settled
        .iter()
        .all(|item| item.generation.result_count == 1 && item.results.len() == 1));
    assert_eq!(
        adapter.retrieved_vendor_values().len(),
        2,
        "listing terminal rows never polls a provider"
    );

    let second = GenerationsService::reconcile_pending_generations(&state, 50)
        .await
        .expect("terminal reconciliation pass");
    assert_eq!(
        (second.scanned, second.settled, second.pending),
        (0, 0, 0),
        "terminal rows are skipped by later reconciliation passes"
    );
    assert_eq!(adapter.retrieved_vendor_values().len(), 2);
}

#[tokio::test]
async fn list_generations_hydrates_results_with_one_batch_lookup_per_page() {
    async fn state_with_records(
        count: usize,
    ) -> (
        crate::service::GenerationsServiceState,
        Arc<InMemoryResultRepository>,
    ) {
        let adapter = ScriptedProvider::new(
            GenerationModality::Image,
            "openai",
            (0..count)
                .map(|_| DispatchBehavior::CompleteWithImage {
                    url: "https://cdn.example/one.png",
                })
                .collect(),
            vec![],
        );
        let result_repo = Arc::new(InMemoryResultRepository::default());
        let provider: Box<dyn GenerationProvider> = Box::new(adapter);
        let state = crate::service::GenerationsServiceState::new(
            Arc::new(InMemoryGenerationRepository::default()),
            result_repo.clone(),
            Arc::new(InMemoryTimelineRepository::default()),
            Arc::new(GenerationsConfig::default()),
            Arc::new(vec![provider]),
            Arc::new(NoopAssetPort),
            Arc::new(RecordingUsagePort::default()),
        );
        for _ in 0..count {
            GenerationsService::create_generation(
                &state,
                &context(),
                GenerationModality::Image,
                "text_to_image",
                &command("openai/gpt-image-2"),
            )
            .await
            .expect("dispatch");
        }
        (state, result_repo)
    }

    let (single_state, single_repo) = state_with_records(1).await;
    let (single_row, _) = GenerationsService::list_generations(
        &single_state,
        &context(),
        ListGenerationsParams {
            page_size: Some(1),
            ..all_records_params()
        },
    )
    .await
    .expect("one-row page");
    assert_eq!(
        single_repo.batch_list_calls(),
        1,
        "a one-row page issues one batch result lookup"
    );
    assert_eq!(single_row.len(), 1);
    assert_eq!(single_row[0].results.len(), 1);

    let (many_state, many_repo) = state_with_records(3).await;
    let (many_rows, _) =
        GenerationsService::list_generations(&many_state, &context(), all_records_params())
            .await
            .expect("multi-row page");
    assert_eq!(
        many_repo.batch_list_calls(),
        1,
        "a multi-row page still issues one batch result lookup"
    );
    assert_eq!(many_rows.len(), 3);
    for item in &many_rows {
        assert_eq!(
            item.results.len(),
            1,
            "every record on the page gets its hydrated result"
        );
        assert_eq!(item.results[0].generation_id, item.generation.id);
    }
    let serialized = serde_json::to_value(&many_rows[0]).expect("serialize list item");
    assert_eq!(serialized["id"], serde_json::json!(many_rows[0].generation.id));
    assert_eq!(
        serialized["results"][0]["generationId"],
        serde_json::json!(many_rows[0].generation.id),
        "the HTTP item carries the record fields at root plus inline results"
    );
    assert!(serialized.get("generation").is_none());
}

#[tokio::test]
async fn a_poll_without_a_vendor_update_stays_readable() {
    // A vendor with nothing to report yet returns no outcome. That is not a
    // missing generation: treating it as one turned a live, successfully
    // created task into a 404 on the very next read.
    let adapter = ScriptedProvider::new(
        GenerationModality::Video,
        "openai",
        vec![DispatchBehavior::PendOnTask {
            vendor: "vidu",
            task_id: "vidu-task-1",
        }],
        // No retrieval script, so the poll yields `Ok(None)`.
        vec![],
    );
    let state = service_state(vec![Box::new(adapter)]);

    let created = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Video,
        "text_to_video",
        &command("vidu/vidu-q1"),
    )
    .await
    .expect("dispatch pends");

    let fetched = GenerationsService::get_generation(&state, &context(), &created.generation.id)
        .await
        .expect("a poll with no update must not report the record as missing");
    assert_eq!(fetched.status, GenerationStatus::Running);
    assert_eq!(fetched.source_provider.as_deref(), Some("vidu"));

    assert!(
        matches!(
            GenerationsService::get_generation(&state, &context(), "does-not-exist").await,
            Err(GenerationsError::NotFound(_))
        ),
        "an id the repository does not know is still a 404"
    );
}

// ---------------------------------------------------------------------------
// Owner isolation
// ---------------------------------------------------------------------------

fn all_records_params() -> ListGenerationsParams {
    ListGenerationsParams {
        cursor: None,
        page_size: Some(20),
        status: None,
        modality: None,
        operation_type: None,
        q: None,
        conversation_id: None,
    }
}

fn ids(records: &[crate::domain::models::GenerationRecordListItem]) -> Vec<&str> {
    records
        .iter()
        .map(|item| item.generation.id.as_str())
        .collect()
}

/// Generation history is personal. Filtering the list by tenant only showed one
/// account's creative sessions to every other account in the same tenant — the
/// client-side symptom was a brand-new account opening the image mode and
/// finding somebody else's sessions in the sidebar.
#[tokio::test]
async fn list_returns_only_the_callers_own_records_within_one_tenant() {
    let adapter = ScriptedProvider::new(
        GenerationModality::Image,
        "openai",
        vec![
            DispatchBehavior::CompleteWithImage {
                url: "https://cdn.example/owner-image.png",
            },
            DispatchBehavior::CompleteWithImage {
                url: "https://cdn.example/other-image.png",
            },
        ],
        vec![],
    );
    let state = service_state(vec![Box::new(adapter)]);

    let mine = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &command("openai/gpt-image-2"),
    )
    .await
    .expect("owner dispatch");
    let mut other_command = command("openai/gpt-image-2");
    other_command.conversation_id = Some("conv-other".to_string());
    let theirs = GenerationsService::create_generation(
        &state,
        &other_user_context(),
        GenerationModality::Image,
        "text_to_image",
        &other_command,
    )
    .await
    .expect("other user dispatch");

    let owner_page = GenerationsService::list_generations(&state, &context(), all_records_params())
        .await
        .expect("owner list");
    assert_eq!(
        ids(&owner_page.0),
        vec![mine.generation.id.as_str()],
        "the owner's page contains only the owner's record"
    );

    let other_page =
        GenerationsService::list_generations(&state, &other_user_context(), all_records_params())
            .await
            .expect("other user list");
    assert_eq!(
        ids(&other_page.0),
        vec![theirs.generation.id.as_str()],
        "another user in the same tenant sees only their own record"
    );

    // The same owner predicate applies to the conversation filter the creative
    // app sends when it reloads one session: the other account's conversation
    // key resolves only for that account.
    let owner_conversation_page = GenerationsService::list_generations(
        &state,
        &context(),
        ListGenerationsParams {
            conversation_id: Some("conv-other".to_string()),
            ..all_records_params()
        },
    )
    .await
    .expect("conversation list");
    assert!(
        owner_conversation_page.0.is_empty(),
        "a conversation key belonging to another account yields no rows"
    );
    let other_conversation_page = GenerationsService::list_generations(
        &state,
        &other_user_context(),
        ListGenerationsParams {
            conversation_id: Some("conv-other".to_string()),
            ..all_records_params()
        },
    )
    .await
    .expect("conversation list");
    assert_eq!(
        ids(&other_conversation_page.0),
        vec![theirs.generation.id.as_str()],
    );
}

/// Every record-scoped endpoint resolves inside the caller's owner scope, so a
/// guessed or leaked generation id cannot read or mutate another account's
/// generation, results, or timeline.
#[tokio::test]
async fn another_user_cannot_read_or_mutate_a_generation_by_id() {
    let adapter = ScriptedProvider::new(
        GenerationModality::Image,
        "openai",
        vec![DispatchBehavior::CompleteWithImage {
            url: "https://cdn.example/private-image.png",
        }],
        vec![],
    );
    let state = service_state(vec![Box::new(adapter)]);
    let created = GenerationsService::create_generation(
        &state,
        &context(),
        GenerationModality::Image,
        "text_to_image",
        &command("openai/gpt-image-2"),
    )
    .await
    .expect("owner dispatch");
    let id = created.generation.id.clone();

    assert!(
        GenerationsService::get_generation(&state, &context(), &id)
            .await
            .is_ok(),
        "the owner still resolves their own record"
    );
    assert!(matches!(
        GenerationsService::get_generation(&state, &other_user_context(), &id).await,
        Err(GenerationsError::NotFound(_))
    ));
    assert!(matches!(
        GenerationsService::list_results(
            &state,
            &other_user_context(),
            &id,
            ListResultsParams {
                generation_id: id.clone(),
                cursor: None,
                page_size: Some(20),
            },
        )
        .await,
        Err(GenerationsError::NotFound(_))
    ));
    assert!(matches!(
        GenerationsService::list_timeline(
            &state,
            &other_user_context(),
            &id,
            ListTimelineParams {
                generation_id: id.clone(),
                cursor: None,
                page_size: Some(20),
            },
        )
        .await,
        Err(GenerationsError::NotFound(_))
    ));
    assert!(matches!(
        GenerationsService::cancel_generation(&state, &other_user_context(), &id, None).await,
        Err(GenerationsError::NotFound(_))
    ));
    assert!(matches!(
        GenerationsService::retry_generation(&state, &other_user_context(), &id, None).await,
        Err(GenerationsError::NotFound(_))
    ));
    assert!(matches!(
        GenerationsService::favorite_generation(
            &state,
            &other_user_context(),
            &id,
            &FavoriteGenerationRequest { favorite: true },
        )
        .await,
        Err(GenerationsError::NotFound(_))
    ));
    assert!(matches!(
        GenerationsService::save_to_assets(
            &state,
            &other_user_context(),
            &id,
            "result-1",
            &SaveGenerationResultToAssetsRequest {
                tenant_id: "tenant-1".to_string(),
                collection_id: None,
                title: None,
                tags: None,
            },
        )
        .await,
        Err(GenerationsError::NotFound(_))
    ));

    let cross_tenant = GenerationsRequestContext::from_parts(
        "tenant-2".to_string(),
        "user-1".to_string(),
        "trace-3".to_string(),
    );
    assert!(
        matches!(
            GenerationsService::get_generation(&state, &cross_tenant, &id).await,
            Err(GenerationsError::NotFound(_))
        ),
        "the same user id in another tenant cannot resolve the record"
    );
}
