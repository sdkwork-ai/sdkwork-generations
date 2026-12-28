//! In-memory create/retry ownership regression tests, no database required.

use crate::config::GenerationsConfig;
use crate::context::GenerationsRequestContext;
use crate::domain::admin::*;
use crate::domain::delivery::*;
use crate::domain::models::*;
use crate::error::GenerationsError;
use crate::ports::*;
use crate::service::{GenerationsService, GenerationsServiceState};
use crate::UnconfiguredGenerationAssetPort;
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

type Slot = (String, String, String, String);

#[derive(Clone)]
struct Reservation {
    fingerprint: String,
    generation: String,
    claimed: bool,
}
#[derive(Clone)]
struct ActionReceipt {
    operation: String,
    fingerprint: String,
    response: Option<serde_json::Value>,
}
#[derive(Default)]
struct Memory {
    slots: Mutex<BTreeMap<Slot, Reservation>>,
    records: Mutex<BTreeMap<String, GenerationRecord>>,
    dispatch_jobs: Mutex<Vec<GenerationDispatchJob>>,
    source_events: Mutex<Vec<GenerationSourceEvent>>,
    reconciliation_runs: Mutex<Vec<ReconciliationRun>>,
    action_receipts: Mutex<BTreeMap<Slot, ActionReceipt>>,
    attempts: Mutex<Vec<GenerationAttempt>>,
    deliveries: Mutex<BTreeMap<String, GenerationDeliverySnapshot>>,
    storage_preferences: Mutex<BTreeMap<(String, String, String), bool>>,
    cancel_calls: Mutex<usize>,
    retry_calls: Mutex<usize>,
    favorite_calls: Mutex<usize>,
}

impl Memory {
    fn owns(record: &GenerationRecord, scope: &GenerationOwnerScope) -> bool {
        record.tenant_id == scope.tenant_id
            && record.user_id == scope.user_id
            && record.organization_id.as_deref().unwrap_or("0")
                == scope.organization_id.as_deref().unwrap_or("0")
    }
}

#[async_trait]
impl GenerationRepository for Memory {
    async fn create(
        &self,
        p: CreateGenerationParams,
    ) -> Result<GenerationRecord, GenerationsError> {
        let id = Uuid::new_v4().to_string();
        let record = GenerationRecord {
            id: id.clone(),
            tenant_id: p.tenant_id,
            organization_id: p.organization_id,
            conversation_id: p.conversation_id,
            user_id: p.user_id,
            modality: GenerationModality::parse(&p.modality).unwrap(),
            operation_type: p.operation_type,
            source_provider: p.source_provider,
            source_job_id: p.source_job_id,
            prompt_preview: p.prompt_preview,
            status: GenerationStatus::Queued,
            favorite: false,
            result_count: 0,
            created_at: "2026-12-19T00:00:00Z".into(),
            updated_at: "2026-12-19T00:00:00Z".into(),
        };
        self.records.lock().unwrap().insert(id, record.clone());
        Ok(record)
    }
    async fn create_scoped(
        &self,
        scope: &GenerationOwnerScope,
        id: String,
        p: CreateGenerationParams,
    ) -> Result<GenerationRecord, GenerationsError> {
        let r = GenerationRecord {
            id: id.clone(),
            tenant_id: p.tenant_id,
            organization_id: p.organization_id,
            conversation_id: p.conversation_id,
            user_id: p.user_id,
            modality: GenerationModality::parse(&p.modality).unwrap(),
            operation_type: p.operation_type,
            source_provider: p.source_provider,
            source_job_id: p.source_job_id,
            prompt_preview: p.prompt_preview,
            status: GenerationStatus::Queued,
            favorite: false,
            result_count: 0,
            created_at: "2026-12-19T00:00:00Z".into(),
            updated_at: "2026-12-19T00:00:00Z".into(),
        };
        assert!(Self::owns(&r, scope));
        let mut records = self.records.lock().unwrap();
        records.insert(id, r.clone());
        Ok(r)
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
            .filter(|r| Self::owns(r, scope))
            .cloned())
    }
    async fn list(
        &self,
        _: &GenerationOwnerScope,
        _: ListGenerationsParams,
    ) -> Result<(Vec<GenerationRecord>, Option<String>, bool), GenerationsError> {
        Ok((vec![], None, false))
    }
    async fn cancel(
        &self,
        scope: &GenerationOwnerScope,
        id: &str,
        _: Option<&str>,
    ) -> Result<Option<GenerationRecord>, GenerationsError> {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records
            .get_mut(id)
            .filter(|record| Self::owns(record, scope))
        else {
            return Ok(None);
        };
        *self.cancel_calls.lock().unwrap() += 1;
        if !matches!(
            record.status,
            GenerationStatus::Succeeded | GenerationStatus::Failed | GenerationStatus::Canceled
        ) {
            record.status = GenerationStatus::Canceled;
            let mut attempts = self.attempts.lock().unwrap();
            if let Some(attempt) = attempts
                .iter_mut()
                .filter(|attempt| attempt.generation_id == id)
                .max_by_key(|attempt| attempt.attempt_no)
            {
                if !matches!(
                    attempt.status,
                    GenerationStatus::Succeeded
                        | GenerationStatus::Failed
                        | GenerationStatus::Canceled
                ) {
                    attempt.status = GenerationStatus::Canceled;
                }
            }
        }
        Ok(Some(record.clone()))
    }
    async fn retry(
        &self,
        scope: &GenerationOwnerScope,
        id: &str,
        _: Option<&str>,
    ) -> Result<Option<GenerationRecord>, GenerationsError> {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records
            .get_mut(id)
            .filter(|record| Self::owns(record, scope))
        else {
            return Ok(None);
        };
        if !matches!(
            record.status,
            GenerationStatus::Failed | GenerationStatus::Canceled
        ) {
            return Ok(None);
        }
        *self.retry_calls.lock().unwrap() += 1;
        record.status = GenerationStatus::Queued;
        // A retry starts a fresh attempt: no task id or count from the failed
        // attempt may survive into it (mirrors the PostgreSQL retry SQL).
        record.source_job_id = None;
        record.result_count = 0;
        Ok(Some(record.clone()))
    }
    async fn begin_attempt(
        &self,
        generation_id: &str,
        trigger: &str,
        requested_model: Option<&str>,
    ) -> Result<Option<i32>, GenerationsError> {
        let records = self.records.lock().unwrap();
        let Some(record) = records.get(generation_id) else {
            return Ok(None);
        };
        let mut attempts = self.attempts.lock().unwrap();
        let attempt_no = attempts
            .iter()
            .filter(|a| a.generation_id == generation_id)
            .map(|a| a.attempt_no)
            .max()
            .unwrap_or(0)
            + 1;
        attempts.push(GenerationAttempt {
            id: format!("attempt-{attempt_no}-{}", Uuid::new_v4()),
            generation_id: generation_id.to_string(),
            tenant_id: record.tenant_id.clone(),
            attempt_no,
            trigger: trigger.to_string(),
            source_provider: record.source_provider.clone().unwrap_or_default(),
            requested_model: requested_model.map(str::to_owned),
            source_job_id: None,
            status: GenerationStatus::Queued,
            error_code: None,
            error_message: None,
            result_count: 0,
            started_at: "2026-12-19T00:00:00Z".into(),
            completed_at: None,
            updated_at: "2026-12-19T00:00:00Z".into(),
        });
        Ok(Some(attempt_no))
    }
    async fn update_current_attempt(
        &self,
        generation_id: &str,
        p: UpdateGenerationAttemptParams,
    ) -> Result<(), GenerationsError> {
        let mut attempts = self.attempts.lock().unwrap();
        let Some(attempt) = attempts
            .iter_mut()
            .filter(|a| a.generation_id == generation_id)
            .max_by_key(|a| a.attempt_no)
        else {
            return Ok(());
        };
        if let Some(provider) = p.source_provider {
            attempt.source_provider = provider;
        }
        if let Some(job_id) = p.source_job_id {
            attempt.source_job_id = Some(job_id);
        }
        if let Some(status) = p.status.and_then(|s| GenerationStatus::parse(&s)) {
            attempt.status = status;
        }
        if p.clear_error {
            attempt.error_code = None;
            attempt.error_message = None;
        }
        if let Some(code) = p.error_code {
            attempt.error_code = Some(code);
        }
        if let Some(message) = p.error_message {
            attempt.error_message = Some(message);
        }
        if let Some(count) = p.result_count {
            attempt.result_count = count;
        }
        Ok(())
    }
    async fn list_attempts(
        &self,
        scope: &GenerationOwnerScope,
        generation_id: &str,
    ) -> Result<Vec<GenerationAttempt>, GenerationsError> {
        let records = self.records.lock().unwrap();
        let Some(record) = records.get(generation_id).filter(|r| Self::owns(r, scope)) else {
            return Ok(vec![]);
        };
        let tenant_id = record.tenant_id.clone();
        let mut attempts: Vec<GenerationAttempt> = self
            .attempts
            .lock()
            .unwrap()
            .iter()
            .filter(|a| a.generation_id == generation_id && a.tenant_id == tenant_id)
            .cloned()
            .collect();
        attempts.sort_by_key(|a| std::cmp::Reverse(a.attempt_no));
        Ok(attempts)
    }
    async fn save_delivery_snapshot(
        &self,
        snapshot: &GenerationDeliverySnapshot,
    ) -> Result<(), GenerationsError> {
        self.deliveries
            .lock()
            .unwrap()
            .insert(snapshot.generation_id.clone(), snapshot.clone());
        Ok(())
    }
    async fn get_delivery_snapshot(
        &self,
        generation_id: &str,
    ) -> Result<Option<GenerationDeliverySnapshot>, GenerationsError> {
        Ok(self.deliveries.lock().unwrap().get(generation_id).cloned())
    }
    async fn get_auto_save_preference(
        &self,
        scope: &GenerationOwnerScope,
    ) -> Result<Option<bool>, GenerationsError> {
        let key = (
            scope.tenant_id.clone(),
            scope
                .organization_id
                .clone()
                .unwrap_or_else(|| "0".to_string()),
            scope.user_id.clone(),
        );
        Ok(self.storage_preferences.lock().unwrap().get(&key).copied())
    }
    async fn set_auto_save_preference(
        &self,
        scope: &GenerationOwnerScope,
        enabled: bool,
    ) -> Result<(), GenerationsError> {
        let key = (
            scope.tenant_id.clone(),
            scope
                .organization_id
                .clone()
                .unwrap_or_else(|| "0".to_string()),
            scope.user_id.clone(),
        );
        self.storage_preferences
            .lock()
            .unwrap()
            .insert(key, enabled);
        Ok(())
    }
    async fn set_favorite(
        &self,
        scope: &GenerationOwnerScope,
        id: &str,
        favorite: bool,
    ) -> Result<Option<GenerationRecord>, GenerationsError> {
        let mut records = self.records.lock().unwrap();
        let Some(record) = records
            .get_mut(id)
            .filter(|record| Self::owns(record, scope))
        else {
            return Ok(None);
        };
        *self.favorite_calls.lock().unwrap() += 1;
        record.favorite = favorite;
        Ok(Some(record.clone()))
    }
    async fn update_provider_state(
        &self,
        p: UpdateGenerationProviderStateParams,
    ) -> Result<Option<GenerationRecord>, GenerationsError> {
        let mut records = self.records.lock().unwrap();
        let Some(r) = records.get_mut(&p.id) else {
            return Ok(None);
        };
        if let Some(status) = p.status.and_then(|s| GenerationStatus::parse(&s)) {
            r.status = status;
        }
        if p.source_job_id.is_some() {
            r.source_job_id = p.source_job_id;
        }
        if p.source_provider.is_some() {
            r.source_provider = p.source_provider;
        }
        if let Some(count) = p.result_count {
            r.result_count = count;
        }
        Ok(Some(r.clone()))
    }
    async fn reserve_creation(
        &self,
        owner: &GenerationOwnerScope,
        key: &str,
        fingerprint: &str,
        _modality: &str,
        _operation_type: &str,
    ) -> Result<CreationReservation, GenerationsError> {
        let slot = (
            owner.tenant_id.clone(),
            owner.user_id.clone(),
            owner.organization_id.clone().unwrap_or_else(|| "0".into()),
            key.into(),
        );
        let mut slots = self.slots.lock().unwrap();
        let reservation = slots
            .entry(slot)
            .or_insert_with(|| Reservation {
                fingerprint: fingerprint.to_string(),
                generation: Uuid::new_v4().to_string(),
                claimed: false,
            })
            .clone();
        if reservation.fingerprint != fingerprint {
            return Ok(CreationReservation::Conflict);
        }
        let records = self.records.lock().unwrap();
        if let Some(record) = records.get(&reservation.generation).or_else(|| {
            records.values().find(|record| {
                record.user_id == owner.user_id
                    && record.tenant_id == owner.tenant_id
                    && record.organization_id.as_deref().unwrap_or("0")
                        == owner.organization_id.as_deref().unwrap_or("0")
                    && record.id == reservation.generation
            })
        }) {
            return Ok(CreationReservation::Replay(record.clone()));
        }
        drop(records);
        let slot = slots
            .values_mut()
            .find(|value| value.generation == reservation.generation)
            .expect("memory reservation");
        if slot.claimed {
            return Err(GenerationsError::Conflict(
                "generation is still being created".into(),
            ));
        }
        slot.claimed = true;
        Ok(CreationReservation::Create {
            id: reservation.generation,
        })
    }
    async fn reserve_action(
        &self,
        scope: &GenerationOwnerScope,
        key: &str,
        operation: &str,
        _generation_id: &str,
        fingerprint: &str,
    ) -> Result<ActionReservation, GenerationsError> {
        let slot = (
            scope.tenant_id.clone(),
            scope.user_id.clone(),
            scope.organization_id.clone().unwrap_or_else(|| "0".into()),
            key.to_string(),
        );
        let mut receipts = self.action_receipts.lock().unwrap();
        if let Some(receipt) = receipts.get(&slot) {
            if receipt.operation != operation || receipt.fingerprint != fingerprint {
                return Ok(ActionReservation::Conflict);
            }
            return Ok(match receipt.response.clone() {
                Some(response) => ActionReservation::Replay(response),
                None => ActionReservation::Conflict,
            });
        }
        receipts.insert(
            slot,
            ActionReceipt {
                operation: operation.into(),
                fingerprint: fingerprint.into(),
                response: None,
            },
        );
        Ok(ActionReservation::Proceed)
    }
    async fn complete_action(
        &self,
        scope: &GenerationOwnerScope,
        key: &str,
        operation: &str,
        response: &serde_json::Value,
    ) -> Result<(), GenerationsError> {
        let slot = (
            scope.tenant_id.clone(),
            scope.user_id.clone(),
            scope.organization_id.clone().unwrap_or_else(|| "0".into()),
            key.to_string(),
        );
        if let Some(receipt) = self.action_receipts.lock().unwrap().get_mut(&slot) {
            if receipt.operation == operation {
                receipt.response = Some(response.clone());
            }
        }
        Ok(())
    }
    async fn release_action(
        &self,
        scope: &GenerationOwnerScope,
        key: &str,
        _operation: &str,
    ) -> Result<(), GenerationsError> {
        let slot = (
            scope.tenant_id.clone(),
            scope.user_id.clone(),
            scope.organization_id.clone().unwrap_or_else(|| "0".into()),
            key.to_string(),
        );
        self.action_receipts.lock().unwrap().remove(&slot);
        Ok(())
    }
}

#[async_trait]
impl GenerationAdminRepository for Memory {
    async fn list_dispatch_jobs(
        &self,
        _: ListDispatchJobsParams,
    ) -> Result<(Vec<GenerationDispatchJob>, Option<String>, bool), GenerationsError> {
        Ok((self.dispatch_jobs.lock().unwrap().clone(), None, false))
    }
    async fn get_dispatch_job(
        &self,
        id: &str,
    ) -> Result<Option<GenerationDispatchJob>, GenerationsError> {
        Ok(self
            .dispatch_jobs
            .lock()
            .unwrap()
            .iter()
            .find(|job| job.id == id)
            .cloned())
    }
    async fn list_source_events(
        &self,
        _: ListSourceEventsParams,
    ) -> Result<(Vec<GenerationSourceEvent>, Option<String>, bool), GenerationsError> {
        Ok((self.source_events.lock().unwrap().clone(), None, false))
    }
    async fn create_reconciliation_run(
        &self,
        request: &CreateReconciliationRunRequest,
    ) -> Result<ReconciliationRun, GenerationsError> {
        let run = ReconciliationRun {
            id: Uuid::new_v4().to_string(),
            tenant_id: request.tenant_id.clone(),
            source_provider: request.source_provider.clone(),
            status: "accepted".into(),
            created_at: "2026-12-20T00:00:00Z".into(),
        };
        self.reconciliation_runs.lock().unwrap().push(run.clone());
        Ok(run)
    }
}

#[derive(Default)]
struct Results {
    rows: Mutex<Vec<GenerationResult>>,
}
#[async_trait]
impl GenerationResultRepository for Results {
    async fn create(&self, r: &GenerationResult) -> Result<GenerationResult, GenerationsError> {
        self.rows.lock().unwrap().push(r.clone());
        Ok(r.clone())
    }
    async fn get(
        &self,
        generation_id: &str,
        result_id: &str,
    ) -> Result<Option<GenerationResult>, GenerationsError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.generation_id == generation_id && r.id == result_id)
            .cloned())
    }
    async fn list(
        &self,
        params: ListResultsParams,
    ) -> Result<(Vec<GenerationResult>, Option<String>, bool), GenerationsError> {
        let rows: Vec<GenerationResult> = self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.generation_id == params.generation_id)
            .cloned()
            .collect();
        Ok((rows, None, false))
    }
    async fn list_for_generations(
        &self,
        generation_ids: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<GenerationResult>>, GenerationsError> {
        let ids: std::collections::HashSet<&str> =
            generation_ids.iter().map(String::as_str).collect();
        let mut grouped: std::collections::HashMap<String, Vec<GenerationResult>> =
            std::collections::HashMap::new();
        for row in self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|row| ids.contains(row.generation_id.as_str()))
        {
            grouped
                .entry(row.generation_id.clone())
                .or_default()
                .push(row.clone());
        }
        Ok(grouped)
    }
    async fn update(&self, r: &GenerationResult) -> Result<GenerationResult, GenerationsError> {
        Ok(r.clone())
    }
    async fn replace_for_generation(
        &self,
        generation_id: &str,
        results: &[GenerationResult],
    ) -> Result<(), GenerationsError> {
        let mut rows = self.rows.lock().unwrap();
        rows.retain(|r| r.generation_id != generation_id);
        rows.extend(results.iter().cloned());
        Ok(())
    }
}
#[derive(Default)]
struct Timeline;
#[async_trait]
impl TimelineRepository for Timeline {
    async fn append(
        &self,
        e: &GenerationTimelineEvent,
    ) -> Result<GenerationTimelineEvent, GenerationsError> {
        Ok(e.clone())
    }
    async fn list(
        &self,
        _: ListTimelineParams,
    ) -> Result<(Vec<GenerationTimelineEvent>, Option<String>, bool), GenerationsError> {
        Ok((vec![], None, false))
    }
}

#[derive(Default)]
struct Provider {
    calls: Mutex<usize>,
}
#[async_trait]
impl GenerationProvider for Provider {
    fn modality(&self) -> GenerationModality {
        GenerationModality::Image
    }
    fn operation_types(&self) -> Vec<&str> {
        vec!["text_to_image"]
    }
    fn vendor(&self) -> &str {
        "test"
    }
    async fn dispatch(
        &self,
        record: &GenerationRecord,
        _: &CreateGenerationCommandRequest,
        _: &GenerationsRequestContext,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        *self.calls.lock().unwrap() += 1;
        Ok(GenerationDispatchOutcome::from_record(record.clone()))
    }
}

fn request() -> CreateGenerationCommandRequest {
    CreateGenerationCommandRequest {
        tenant_id: "ignored".into(),
        organization_id: None,
        prompt: "A lighthouse".into(),
        model: None,
        input_asset_ids: None,
        parameters: Some(serde_json::json!({"size": "1024x1024"})),
        conversation_id: None,
    }
}
fn owner(org: Option<&str>) -> GenerationsRequestContext {
    let mut ctx =
        GenerationsRequestContext::from_parts("tenant-a".into(), "user-a".into(), "trace-a".into());
    if let Some(org) = org {
        ctx.http.organization_id = Some(org.into());
    }
    ctx
}

fn state(repo: Arc<Memory>, provider: Arc<Provider>) -> GenerationsServiceState {
    GenerationsServiceState::new(
        repo,
        Arc::new(Results::default()),
        Arc::new(Timeline),
        Arc::new(GenerationsConfig::default()),
        Arc::new(vec![Box::new(TestProvider(provider))]),
        Arc::new(UnconfiguredGenerationAssetPort),
        Arc::new(NoUsage),
    )
}

#[derive(Clone)]
struct TestProvider(Arc<Provider>);
#[async_trait]
impl GenerationProvider for TestProvider {
    fn modality(&self) -> GenerationModality {
        self.0.modality()
    }
    fn operation_types(&self) -> Vec<&str> {
        self.0.operation_types()
    }
    fn vendor(&self) -> &str {
        self.0.vendor()
    }
    async fn dispatch(
        &self,
        record: &GenerationRecord,
        command: &CreateGenerationCommandRequest,
        context: &GenerationsRequestContext,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        self.0.dispatch(record, command, context).await
    }
}

#[derive(Default)]
struct NoUsage;
#[async_trait]
impl GenerationUsagePort for NoUsage {
    async fn record_usage(&self, _: &GenerationUsageFact) -> Result<(), GenerationsError> {
        Ok(())
    }
}

#[tokio::test]
async fn creation_keys_replay_within_scope_and_dispatch_only_once() {
    let repo = Arc::new(Memory::default());
    let provider = Arc::new(Provider::default());
    let state = state(repo.clone(), provider.clone());
    let cmd = request();
    let first = GenerationsService::create_generation_for_key(
        &state,
        &owner(Some("org-7")),
        GenerationModality::Image,
        "text_to_image",
        &cmd,
        Some("key-one"),
    )
    .await
    .unwrap();
    let replay = GenerationsService::create_generation_for_key(
        &state,
        &owner(Some("org-7")),
        GenerationModality::Image,
        "text_to_image",
        &cmd,
        Some("key-one"),
    )
    .await
    .unwrap();
    assert_eq!(first.generation.id, replay.generation.id);
    assert_eq!(replay.generation.id, repository_id(&repo, "key-one"));
    assert_eq!(*provider.calls.lock().unwrap(), 1);
    let stored = repo
        .records
        .lock()
        .unwrap()
        .get(&first.generation.id)
        .cloned()
        .expect("generation persisted");
    assert_eq!(
        stored.source_provider.as_deref(),
        Some("test"),
        "the resolved vendor is stored before provider dispatch"
    );
    assert_eq!(stored.tenant_id, "tenant-a");
    assert_eq!(stored.user_id, "user-a");
    assert_eq!(stored.organization_id.as_deref(), Some("org-7"));
}

fn repository_id(repo: &Memory, _key: &str) -> String {
    repo.slots
        .lock()
        .unwrap()
        .values()
        .find(|slot| slot.generation.len() > 5)
        .expect("creation was reserved")
        .generation
        .clone()
}

#[tokio::test]
async fn creation_keys_reject_changed_input_and_other_owner() {
    let repo = Arc::new(Memory::default());
    let provider = Arc::new(Provider::default());
    let state = state(repo.clone(), provider.clone());
    let cmd = request();
    let _ = GenerationsService::create_generation_for_key(
        &state,
        &owner(None),
        GenerationModality::Image,
        "text_to_image",
        &cmd,
        Some("key-one"),
    )
    .await
    .unwrap();
    let mut changed = cmd.clone();
    changed.prompt = "A different lighthouse".into();
    let err = GenerationsService::create_generation_for_key(
        &state,
        &owner(None),
        GenerationModality::Image,
        "text_to_image",
        &changed,
        Some("key-one"),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status_code(), 409);
    assert_eq!(*provider.calls.lock().unwrap(), 1);
    let reserved = repository_id(&repo, "key-one");
    let identity = (
        "tenant-a".into(),
        "user-a".into(),
        "org-7".into(),
        "key-one".into(),
    );
    let other = GenerationsService::create_generation_for_key(
        &state,
        &owner(Some("org-7")),
        GenerationModality::Image,
        "text_to_image",
        &cmd,
        Some("key-one"),
    )
    .await
    .unwrap();
    assert_ne!(
        other.generation.id, reserved,
        "a different organization must not replay another owner"
    );
    assert_eq!(other.generation.organization_id.as_deref(), Some("org-7"));
    assert_eq!(*provider.calls.lock().unwrap(), 2);
    let slots = &repo.slots;
    assert!(slots
        .lock()
        .unwrap()
        .get_mut(&identity)
        .is_some_and(|slot| {
            slot.claimed = true;
            true
        }));
}

#[test]
fn audio_inputs_are_validated_before_provider_resolution() {
    let mut cmd = request();
    cmd.prompt = String::new();
    for invalid in [
        serde_json::json!({}),
        serde_json::json!({"audioUrl":"drive://not-public"}),
    ] {
        cmd.parameters = Some(invalid);
        assert!(
            crate::service::generations_service::validate_operation_inputs(
                GenerationModality::Voice,
                "transcription",
                &cmd
            )
            .is_err()
        );
        assert!(
            crate::service::generations_service::validate_operation_inputs(
                GenerationModality::Voice,
                "translation",
                &cmd
            )
            .is_err()
        );
    }
    cmd.parameters = Some(serde_json::json!({"audioUrl":"https://media.example/a.wav"}));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Voice,
            "transcription",
            &cmd
        )
        .is_ok()
    );
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Voice,
            "translation",
            &cmd
        )
        .is_ok()
    );
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "motion_mimicry",
            &cmd
        )
        .is_err()
    );
}

#[test]
fn operation_inputs_accept_promptless_lyrics_and_require_operation_materials() {
    let mut cmd = request();
    cmd.prompt = String::new();
    cmd.parameters = Some(serde_json::json!({ "lyrics": "One supplied line" }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Music,
            "lyrics_to_music",
            &cmd
        )
        .is_ok(),
        "lyrics-only music must not require a prompt"
    );
    cmd.parameters = Some(serde_json::json!({}));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Music,
            "lyrics_to_music",
            &cmd
        )
        .is_err()
    );

    cmd.prompt = "A lighthouse".into();
    let reference_image = serde_json::json!([
        { "url": "https://media.example/reference.png" }
    ]);
    let reference_video = serde_json::json!([
        { "url": "https://media.example/source.mp4" }
    ]);
    for (modality, operation) in [
        (GenerationModality::Image, "image_edit"),
        (GenerationModality::Video, "image_to_video"),
    ] {
        cmd.parameters = Some(serde_json::json!({}));
        assert!(
            crate::service::generations_service::validate_operation_inputs(
                modality.clone(),
                operation,
                &cmd
            )
            .is_err()
        );
        cmd.parameters = Some(serde_json::json!({ "referenceImages": reference_image }));
        assert!(
            crate::service::generations_service::validate_operation_inputs(
                modality, operation, &cmd
            )
            .is_ok()
        );
    }

    cmd.parameters = Some(serde_json::json!({}));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "video_extend",
            &cmd
        )
        .is_err()
    );
    cmd.parameters = Some(serde_json::json!({ "referenceVideos": reference_video }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "video_extend",
            &cmd
        )
        .is_ok()
    );

    cmd.parameters = Some(serde_json::json!({}));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "avatar_video",
            &cmd
        )
        .is_err()
    );
    cmd.parameters = Some(serde_json::json!({ "referenceImages": reference_image }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "avatar_video",
            &cmd
        )
        .is_ok()
    );
    cmd.parameters = Some(serde_json::json!({
        "referenceImages": reference_image,
        "audioUrl": "https://media.example/driving.mp3"
    }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "avatar_video",
            &cmd
        )
        .is_err(),
        "avatar must not accept both prompt and audioUrl"
    );
    cmd.prompt = String::new();
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "avatar_video",
            &cmd
        )
        .is_ok()
    );

    cmd.parameters = Some(serde_json::json!({ "referenceVideos": reference_video }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "motion_mimicry",
            &cmd
        )
        .is_err()
    );
    cmd.parameters = Some(serde_json::json!({
        "referenceImages": reference_image,
        "referenceVideos": reference_video
    }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "motion_mimicry",
            &cmd
        )
        .is_ok()
    );
}

#[test]
fn tagged_reference_assets_satisfy_video_material_validation() {
    let mut cmd = request();
    cmd.prompt = "A campfire".into();
    cmd.parameters = Some(serde_json::json!({
        "referenceAssets": [
            { "role": "first_frame", "url": "https://media.example/start.png" }
        ]
    }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "image_to_video",
            &cmd
        )
        .is_ok()
    );

    cmd.parameters = Some(serde_json::json!({
        "referenceAssets": [
            { "role": "last_frame", "url": "https://media.example/end.png" }
        ]
    }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "image_to_video",
            &cmd
        )
        .is_err()
    );

    cmd.parameters = Some(serde_json::json!({
        "referenceAssets": [
            { "role": "video", "url": "https://media.example/source.mp4" }
        ]
    }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Video,
            "video_extend",
            &cmd
        )
        .is_ok()
    );
}

#[test]
fn image_operation_only_controls_are_rejected_before_dispatch() {
    let mut cmd = request();
    cmd.prompt = "Keep the product, change the background".into();
    cmd.parameters = Some(serde_json::json!({
        "referenceImages": [{ "url": "https://media.example/product.png" }],
        "style": "vivid"
    }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Image,
            "image_edit",
            &cmd
        )
        .is_err()
    );

    cmd.parameters = Some(serde_json::json!({
        "mask": "https://media.example/mask.png"
    }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Image,
            "text_to_image",
            &cmd
        )
        .is_err()
    );

    cmd.parameters = Some(serde_json::json!({
        "style": "vivid",
        "watermark": true
    }));
    assert!(
        crate::service::generations_service::validate_operation_inputs(
            GenerationModality::Image,
            "text_to_image",
            &cmd
        )
        .is_ok()
    );
}

struct CoverageProvider {
    modality: GenerationModality,
    calls: Arc<Mutex<usize>>,
}

#[async_trait]
impl GenerationProvider for CoverageProvider {
    fn modality(&self) -> GenerationModality {
        self.modality.clone()
    }
    fn operation_types(&self) -> Vec<&str> {
        match self.modality {
            GenerationModality::Image => vec!["text_to_image", "image_edit"],
            GenerationModality::Video => vec![
                "text_to_video",
                "image_to_video",
                "video_extend",
                "avatar_video",
                "motion_mimicry",
            ],
            GenerationModality::Music => vec!["text_to_music", "lyrics_to_music"],
            GenerationModality::Sfx => vec!["sound_effects"],
            GenerationModality::Voice => vec!["speech", "transcription", "translation"],
            GenerationModality::Audio => vec![],
        }
    }
    fn vendor(&self) -> &str {
        "coverage"
    }
    async fn dispatch(
        &self,
        record: &GenerationRecord,
        _: &CreateGenerationCommandRequest,
        _: &GenerationsRequestContext,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        *self.calls.lock().unwrap() += 1;
        Ok(GenerationDispatchOutcome::from_record(record.clone()))
    }
}

fn coverage_state_with_calls(repo: Arc<Memory>) -> (GenerationsServiceState, Arc<Mutex<usize>>) {
    let calls = Arc::new(Mutex::new(0));
    let providers: Vec<Box<dyn GenerationProvider>> = vec![
        Box::new(CoverageProvider {
            modality: GenerationModality::Image,
            calls: calls.clone(),
        }),
        Box::new(CoverageProvider {
            modality: GenerationModality::Video,
            calls: calls.clone(),
        }),
        Box::new(CoverageProvider {
            modality: GenerationModality::Music,
            calls: calls.clone(),
        }),
        Box::new(CoverageProvider {
            modality: GenerationModality::Sfx,
            calls: calls.clone(),
        }),
        Box::new(CoverageProvider {
            modality: GenerationModality::Voice,
            calls: calls.clone(),
        }),
    ];
    (
        GenerationsServiceState::new(
            repo,
            Arc::new(Results::default()),
            Arc::new(Timeline),
            Arc::new(GenerationsConfig::default()),
            Arc::new(providers),
            Arc::new(UnconfiguredGenerationAssetPort),
            Arc::new(NoUsage),
        ),
        calls,
    )
}

fn coverage_state(repo: Arc<Memory>) -> GenerationsServiceState {
    coverage_state_with_calls(repo).0
}

fn coverage_command(operation: &str) -> CreateGenerationCommandRequest {
    let mut cmd = request();
    cmd.parameters = match operation {
        "image_edit" | "image_to_video" => Some(serde_json::json!({
            "referenceImages": [{ "url": "https://media.example/reference.png" }]
        })),
        "video_extend" => Some(serde_json::json!({
            "referenceVideos": [{ "url": "https://media.example/source.mp4" }]
        })),
        "avatar_video" => {
            cmd.prompt = String::new();
            Some(serde_json::json!({
                "referenceImages": [{ "url": "https://media.example/portrait.png" }],
                "audioUrl": "https://media.example/driving.mp3"
            }))
        }
        "motion_mimicry" => Some(serde_json::json!({
            "referenceImages": [{ "url": "https://media.example/character.png" }],
            "referenceVideos": [{ "url": "https://media.example/motion.mp4" }]
        })),
        "lyrics_to_music" => Some(serde_json::json!({ "lyrics": "One supplied line" })),
        "transcription" | "translation" => {
            cmd.prompt = String::new();
            Some(serde_json::json!({ "audioUrl": "https://media.example/voice.wav" }))
        }
        _ => Some(serde_json::json!({})),
    };
    cmd
}

#[tokio::test]
async fn every_creation_operation_runs_through_reservation_scoping_and_dispatch() {
    let cases = [
        (GenerationModality::Image, "text_to_image"),
        (GenerationModality::Image, "image_edit"),
        (GenerationModality::Video, "text_to_video"),
        (GenerationModality::Video, "image_to_video"),
        (GenerationModality::Video, "video_extend"),
        (GenerationModality::Video, "avatar_video"),
        (GenerationModality::Video, "motion_mimicry"),
        (GenerationModality::Music, "text_to_music"),
        (GenerationModality::Music, "lyrics_to_music"),
        (GenerationModality::Sfx, "sound_effects"),
        (GenerationModality::Voice, "speech"),
        (GenerationModality::Voice, "transcription"),
        (GenerationModality::Voice, "translation"),
    ];
    let repo = Arc::new(Memory::default());
    let state = coverage_state(repo.clone());
    let ctx = owner(Some("org-coverage"));
    let expected_count = cases.len();
    for (modality, operation) in cases {
        let command = coverage_command(operation);
        let response = GenerationsService::create_generation_for_key(
            &state,
            &ctx,
            modality.clone(),
            operation,
            &command,
            Some(&format!("key-{operation}")),
        )
        .await
        .unwrap_or_else(|error| panic!("{operation} failed: {error}"));
        assert_eq!(response.generation.operation_type, operation);
        assert_eq!(response.generation.modality, modality);
        assert_eq!(
            response.generation.source_provider.as_deref(),
            Some("coverage")
        );
        assert_eq!(
            response.generation.organization_id.as_deref(),
            Some("org-coverage")
        );
        assert_eq!(response.generation.tenant_id, "tenant-a");
        assert_eq!(response.generation.user_id, "user-a");
    }
    assert_eq!(repo.records.lock().unwrap().len(), expected_count);
}

#[tokio::test]
async fn backend_operators_read_jobs_events_and_persist_reconciliation_runs() {
    let repo = Arc::new(Memory::default());
    let job = GenerationDispatchJob {
        id: "job-1".into(),
        generation_id: "generation-1".into(),
        source_provider: "openai".into(),
        operation_type: "image_edit".into(),
        status: "pending".into(),
        attempt_count: 0,
        lease_owner: None,
        lease_expires_at: None,
        next_attempt_at: Some("2026-12-20T00:00:00Z".into()),
        created_at: "2026-12-20T00:00:00Z".into(),
        updated_at: "2026-12-20T00:00:00Z".into(),
    };
    repo.dispatch_jobs.lock().unwrap().push(job.clone());
    repo.source_events
        .lock()
        .unwrap()
        .push(GenerationSourceEvent {
            id: "event-1".into(),
            source_provider: "kling".into(),
            source_event_id: "provider-event-1".into(),
            status: "received".into(),
            received_at: "2026-12-20T00:00:00Z".into(),
        });
    let state = coverage_state(repo.clone()).with_admin_repository(repo.clone());

    let (jobs, page) = GenerationsService::list_dispatch_jobs(
        &state,
        ListDispatchJobsParams {
            status: Some("pending".into()),
            page_size: Some(20),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].generation_id, "generation-1");
    assert_eq!(jobs[0].attempt_count, 0);
    assert_eq!(page.mode, "cursor");
    assert!(!page.has_more);
    assert_eq!(
        GenerationsService::get_dispatch_job(&state, "job-1")
            .await
            .unwrap()
            .id,
        "job-1"
    );
    assert_eq!(
        GenerationsService::get_dispatch_job(&state, "missing")
            .await
            .unwrap_err()
            .status_code(),
        404
    );

    let (events, events_page) = GenerationsService::list_source_events(
        &state,
        ListSourceEventsParams {
            source_provider: Some("kling".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].source_event_id, "provider-event-1");
    assert!(!events_page.has_more);

    let run = GenerationsService::create_reconciliation_run(
        &state,
        &CreateReconciliationRunRequest {
            tenant_id: "tenant-a".into(),
            source_provider: Some("kling".into()),
            operator_id: "operator-1".into(),
            dry_run: Some(true),
        },
    )
    .await
    .unwrap();
    assert_eq!(run.status, "accepted");
    assert_eq!(run.tenant_id, "tenant-a");
    assert_eq!(run.source_provider.as_deref(), Some("kling"));
    assert_eq!(repo.reconciliation_runs.lock().unwrap().len(), 1);

    assert!(GenerationsService::create_reconciliation_run(
        &state,
        &CreateReconciliationRunRequest {
            tenant_id: "  ".into(),
            source_provider: None,
            operator_id: "operator-1".into(),
            dry_run: None
        },
    )
    .await
    .is_err());
    assert!(GenerationsService::create_reconciliation_run(
        &state,
        &CreateReconciliationRunRequest {
            tenant_id: "tenant-a".into(),
            source_provider: None,
            operator_id: "".into(),
            dry_run: None
        },
    )
    .await
    .is_err());

    let unconfigured = coverage_state(Arc::new(Memory::default()));
    assert_eq!(
        GenerationsService::list_dispatch_jobs(&unconfigured, ListDispatchJobsParams::default())
            .await
            .unwrap_err()
            .status_code(),
        501
    );
}

#[tokio::test]
async fn management_action_keys_replay_without_repeating_side_effects_and_conflict_on_change() {
    let repo = Arc::new(Memory::default());
    let (state, dispatch_calls) = coverage_state_with_calls(repo.clone());
    let context = owner(Some("org-actions"));
    let created = GenerationsService::create_generation_for_key(
        &state,
        &context,
        GenerationModality::Image,
        "text_to_image",
        &coverage_command("text_to_image"),
        Some("create-action-1"),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();
    assert_eq!(*dispatch_calls.lock().unwrap(), 1);

    repo.records.lock().unwrap().get_mut(&id).unwrap().status = GenerationStatus::Failed;
    let retried = GenerationsService::retry_generation_for_key(
        &state,
        &context,
        &id,
        Some("transient provider error"),
        Some("retry-key-1"),
    )
    .await
    .unwrap();
    assert_eq!(retried.status, GenerationStatus::Queued);
    let retry_replay = GenerationsService::retry_generation_for_key(
        &state,
        &context,
        &id,
        Some("transient provider error"),
        Some("retry-key-1"),
    )
    .await
    .unwrap();
    assert_eq!(retry_replay.id, id);
    assert_eq!(*repo.retry_calls.lock().unwrap(), 1);
    assert_eq!(
        *dispatch_calls.lock().unwrap(),
        2,
        "retry re-dispatches the original command"
    );
    assert_eq!(retry_replay.status, GenerationStatus::Queued);
    let conflict = GenerationsService::retry_generation_for_key(
        &state,
        &context,
        &id,
        Some("a different reason"),
        Some("retry-key-1"),
    )
    .await
    .unwrap_err();
    assert_eq!(conflict.status_code(), 409);
    let not_retryable = GenerationsService::retry_generation_for_key(
        &state,
        &context,
        &id,
        None,
        Some("retry-key-2"),
    )
    .await
    .unwrap_err();
    assert_eq!(not_retryable.status_code(), 409);

    let canceled = GenerationsService::cancel_generation_for_key(
        &state,
        &context,
        &id,
        Some("no longer needed"),
        Some("cancel-key-1"),
    )
    .await
    .unwrap();
    assert_eq!(canceled.status, GenerationStatus::Canceled);
    let cancel_replay = GenerationsService::cancel_generation_for_key(
        &state,
        &context,
        &id,
        Some("no longer needed"),
        Some("cancel-key-1"),
    )
    .await
    .unwrap();
    assert_eq!(cancel_replay.status, GenerationStatus::Canceled);
    assert_eq!(*repo.cancel_calls.lock().unwrap(), 1);

    let favorited = GenerationsService::favorite_generation_for_key(
        &state,
        &context,
        &id,
        &FavoriteGenerationRequest { favorite: true },
        Some("favorite-key-1"),
    )
    .await
    .unwrap();
    assert!(favorited.favorite);
    let favorite_replay = GenerationsService::favorite_generation_for_key(
        &state,
        &context,
        &id,
        &FavoriteGenerationRequest { favorite: true },
        Some("favorite-key-1"),
    )
    .await
    .unwrap();
    assert!(favorite_replay.favorite);
    assert_eq!(*repo.favorite_calls.lock().unwrap(), 1);

    assert_eq!(
        GenerationsService::cancel_generation_for_key(&state, &context, &id, None, Some("   "))
            .await
            .unwrap_err()
            .status_code(),
        400
    );
    let other_owner = owner(Some("org-other"));
    assert_eq!(
        GenerationsService::cancel_generation_for_key(
            &state,
            &other_owner,
            &id,
            None,
            Some("cancel-key-1")
        )
        .await
        .unwrap_err()
        .status_code(),
        404
    );
}

/// Provider that scripts two attempts: the first settles failed with a stale
/// result and vendor task id; the retry settles succeeded with a fresh result.
struct ScriptedAttemptProvider {
    calls: Mutex<usize>,
}

#[async_trait]
impl GenerationProvider for ScriptedAttemptProvider {
    fn modality(&self) -> GenerationModality {
        GenerationModality::Image
    }
    fn operation_types(&self) -> Vec<&str> {
        vec!["text_to_image"]
    }
    fn vendor(&self) -> &str {
        "scripted"
    }
    async fn dispatch(
        &self,
        record: &GenerationRecord,
        _: &CreateGenerationCommandRequest,
        _: &GenerationsRequestContext,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        let attempt = {
            let mut calls = self.calls.lock().unwrap();
            *calls += 1;
            *calls
        };
        let mut record = record.clone();
        record.source_provider = Some("scripted".into());
        record.status = if attempt == 1 {
            GenerationStatus::Failed
        } else {
            GenerationStatus::Succeeded
        };
        record.source_job_id = Some(format!("job-{attempt}"));
        record.result_count = 1;
        let result = GenerationResult {
            id: format!("{}:attempt-{attempt}-result", record.id),
            generation_id: record.id.clone(),
            result_type: "image".into(),
            drive_space_id: None,
            drive_node_id: None,
            drive_uri: None,
            resource_snapshot: Some(MediaResource {
                media_resource_id: None,
                kind: Some("image".into()),
                source: Some("generated".into()),
                url: Some("https://vendor.example/result.png".into()),
                public_url: Some("https://vendor.example/result.png".into()),
                uri: Some("https://vendor.example/result.png".into()),
                media_type: Some("image".into()),
                content_type: Some("image/png".into()),
                width: None,
                height: None,
                duration_ms: None,
                size_bytes: None,
                checksum_sha256: None,
                metadata: None,
                expires_at: None,
            }),
            asset_id: None,
            preview_text: None,
            created_at: "2026-12-19T00:00:00Z".into(),
        };
        let timeline_events = if attempt == 1 {
            vec![GenerationTimelineEvent {
                id: format!("{}:provider-failed", record.id),
                generation_id: record.id.clone(),
                event_type: "generation.provider_failed".into(),
                message: Some("vendor rejected the request".into()),
                payload: None,
                created_at: "2026-12-19T00:00:00Z".into(),
            }]
        } else {
            vec![]
        };
        Ok(GenerationDispatchOutcome {
            record,
            results: vec![result],
            timeline_events,
            usage: None,
        })
    }
}

#[tokio::test]
async fn retry_starts_a_traceable_attempt_and_replaces_previous_results() {
    let repo = Arc::new(Memory::default());
    let results = Arc::new(Results::default());
    let state = GenerationsServiceState::new(
        repo.clone(),
        results.clone(),
        Arc::new(Timeline),
        Arc::new(GenerationsConfig::default()),
        Arc::new(vec![Box::new(ScriptedAttemptProvider {
            calls: Mutex::new(0),
        })]),
        Arc::new(UnconfiguredGenerationAssetPort),
        Arc::new(NoUsage),
    );
    let context = owner(None);
    let created = GenerationsService::create_generation(
        &state,
        &context,
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();
    assert_eq!(created.generation.status, GenerationStatus::Failed);
    assert_eq!(created.generation.source_job_id.as_deref(), Some("job-1"));
    let first_rows: Vec<GenerationResult> = results.rows.lock().unwrap().clone();
    assert_eq!(first_rows.len(), 1);
    assert_eq!(first_rows[0].id, format!("{id}:attempt-1-result"));

    let retried = GenerationsService::retry_generation(
        &state,
        &context,
        &id,
        Some("transient provider failure"),
    )
    .await
    .unwrap();
    assert_eq!(retried.status, GenerationStatus::Succeeded);
    assert_eq!(
        retried.source_job_id.as_deref(),
        Some("job-2"),
        "the retried attempt must not inherit the failed task id"
    );
    assert_eq!(retried.result_count, 1);

    let rows = results.rows.lock().unwrap().clone();
    assert_eq!(
        rows.len(),
        1,
        "a retry replaces, not accumulates, the previous attempt's results"
    );
    assert_eq!(rows[0].id, format!("{id}:attempt-2-result"));

    let attempts = GenerationsService::list_generation_attempts(&state, &context, &id)
        .await
        .unwrap();
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        (attempts[0].attempt_no, attempts[0].trigger.as_str()),
        (2, "retry")
    );
    assert_eq!(attempts[0].status, GenerationStatus::Succeeded);
    assert_eq!(attempts[0].source_job_id.as_deref(), Some("job-2"));
    assert_eq!(attempts[0].result_count, 1);
    assert_eq!(
        (attempts[1].attempt_no, attempts[1].trigger.as_str()),
        (1, "create")
    );
    assert_eq!(attempts[1].status, GenerationStatus::Failed);
    assert_eq!(attempts[1].source_job_id.as_deref(), Some("job-1"));
    assert_eq!(attempts[1].result_count, 1);
    assert_eq!(attempts[1].error_code.as_deref(), Some("50201"));
    assert_eq!(
        attempts[1].error_message.as_deref(),
        Some("vendor rejected the request")
    );
    assert!(attempts[0].error_code.is_none());

    let other = owner(Some("other-org"));
    assert_eq!(
        GenerationsService::list_generation_attempts(&state, &other, &id)
            .await
            .unwrap_err()
            .status_code(),
        404
    );
}

/// Provider that accepts the work and leaves the generation running (async).
struct PendingProvider {
    calls: Mutex<usize>,
}

#[async_trait]
impl GenerationProvider for PendingProvider {
    fn modality(&self) -> GenerationModality {
        GenerationModality::Image
    }
    fn operation_types(&self) -> Vec<&str> {
        vec!["text_to_image"]
    }
    fn vendor(&self) -> &str {
        "scripted"
    }
    async fn dispatch(
        &self,
        record: &GenerationRecord,
        _: &CreateGenerationCommandRequest,
        _: &GenerationsRequestContext,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        *self.calls.lock().unwrap() += 1;
        let mut record = record.clone();
        record.source_provider = Some("scripted".into());
        record.source_job_id = Some("job-pending".into());
        record.status = GenerationStatus::Running;
        Ok(GenerationDispatchOutcome::from_record(record))
    }
}

#[tokio::test]
async fn cancel_marks_the_current_attempt_canceled() {
    let repo = Arc::new(Memory::default());
    let state = GenerationsServiceState::new(
        repo.clone(),
        Arc::new(Results::default()),
        Arc::new(Timeline),
        Arc::new(GenerationsConfig::default()),
        Arc::new(vec![Box::new(PendingProvider {
            calls: Mutex::new(0),
        })]),
        Arc::new(UnconfiguredGenerationAssetPort),
        Arc::new(NoUsage),
    );
    let context = owner(None);
    let created = GenerationsService::create_generation(
        &state,
        &context,
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    assert_eq!(created.generation.status, GenerationStatus::Running);
    let id = created.generation.id.clone();

    let canceled = GenerationsService::cancel_generation(&state, &context, &id, Some("stop"))
        .await
        .unwrap();
    assert_eq!(canceled.status, GenerationStatus::Canceled);

    let attempts = GenerationsService::list_generation_attempts(&state, &context, &id)
        .await
        .unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].status, GenerationStatus::Canceled);
    assert_eq!(attempts[0].source_job_id.as_deref(), Some("job-pending"));
}

struct SingleSuccessProvider {
    calls: Mutex<usize>,
}

#[async_trait]
impl GenerationProvider for SingleSuccessProvider {
    fn modality(&self) -> GenerationModality {
        GenerationModality::Image
    }
    fn operation_types(&self) -> Vec<&str> {
        vec!["text_to_image"]
    }
    fn vendor(&self) -> &str {
        "scripted"
    }
    async fn dispatch(
        &self,
        record: &GenerationRecord,
        _: &CreateGenerationCommandRequest,
        _: &GenerationsRequestContext,
    ) -> Result<GenerationDispatchOutcome, GenerationsError> {
        *self.calls.lock().unwrap() += 1;
        let mut record = record.clone();
        record.source_provider = Some("scripted".into());
        record.source_job_id = Some("job-done".into());
        record.status = GenerationStatus::Succeeded;
        record.result_count = 1;
        let results = vec![GenerationResult {
            id: format!("{}:done-result", record.id),
            generation_id: record.id.clone(),
            result_type: "image".into(),
            drive_space_id: None,
            drive_node_id: None,
            drive_uri: None,
            resource_snapshot: Some(MediaResource {
                media_resource_id: None,
                kind: Some("image".into()),
                source: Some("generated".into()),
                url: Some("https://vendor.example/result.png".into()),
                public_url: Some("https://vendor.example/result.png".into()),
                uri: Some("https://vendor.example/result.png".into()),
                media_type: Some("image".into()),
                content_type: Some("image/png".into()),
                width: None,
                height: None,
                duration_ms: None,
                size_bytes: None,
                checksum_sha256: None,
                metadata: None,
                expires_at: None,
            }),
            asset_id: None,
            preview_text: None,
            created_at: "2026-12-19T00:00:00Z".into(),
        }];
        Ok(GenerationDispatchOutcome {
            record,
            results,
            timeline_events: vec![],
            usage: None,
        })
    }
}

#[tokio::test]
async fn persisting_the_same_generation_again_replaces_instead_of_accumulating_results() {
    let repo = Arc::new(Memory::default());
    let results = Arc::new(Results::default());
    let state = GenerationsServiceState::new(
        repo.clone(),
        results.clone(),
        Arc::new(Timeline),
        Arc::new(GenerationsConfig::default()),
        Arc::new(vec![Box::new(SingleSuccessProvider {
            calls: Mutex::new(0),
        })]),
        Arc::new(UnconfiguredGenerationAssetPort),
        Arc::new(NoUsage),
    );
    let context = owner(None);
    let created = GenerationsService::create_generation(
        &state,
        &context,
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();
    assert_eq!(results.rows.lock().unwrap().len(), 1);

    // A duplicate/concurrent poll outcome is persisted again with its own new
    // result ids: the store must be replaced, never accumulated.
    let mut record = created.generation.clone();
    record.status = GenerationStatus::Succeeded;
    record.result_count = 1;
    let outcome = GenerationDispatchOutcome {
        record: record.clone(),
        results: vec![GenerationResult {
            id: format!("{id}:second-result"),
            generation_id: id.clone(),
            result_type: "image".into(),
            drive_space_id: None,
            drive_node_id: None,
            drive_uri: None,
            resource_snapshot: None,
            asset_id: None,
            preview_text: None,
            created_at: "2026-12-19T00:00:00Z".into(),
        }],
        timeline_events: vec![],
        usage: None,
    };
    crate::service::generations_service::persist_outcome(
        &state,
        outcome,
        GenerationUsageSource::Retrieve,
    )
    .await
    .unwrap();
    let rows = results.rows.lock().unwrap().clone();
    assert_eq!(
        rows.len(),
        1,
        "a repeated persist must not duplicate results"
    );
    assert_eq!(rows[0].id, format!("{id}:second-result"));
    assert_eq!(
        repo.records.lock().unwrap().get(&id).unwrap().result_count,
        1
    );

    // A pending outcome (no results yet) must leave the stored result set alone.
    let mut pending = record;
    pending.status = GenerationStatus::Running;
    crate::service::generations_service::persist_outcome(
        &state,
        GenerationDispatchOutcome::from_record(pending),
        GenerationUsageSource::Retrieve,
    )
    .await
    .unwrap();
    assert_eq!(results.rows.lock().unwrap().len(), 1);
}

/// Storage-center policy stub: fixed delivery mode and vendor asset TTL.
struct FixedDeliveryResolver {
    mode: GenerationDeliveryMode,
    ttl: Option<i32>,
}

impl GenerationDeliveryResolver for FixedDeliveryResolver {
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
            snapshot.delivery_mode = self.mode;
            snapshot.vendor_asset_ttl_seconds = self.ttl;
            Ok(snapshot)
        })
    }
}

#[tokio::test]
async fn remote_only_results_keep_the_provider_url_and_its_expiry() {
    let repo = Arc::new(Memory::default());
    let results = Arc::new(Results::default());
    let state = GenerationsServiceState::new(
        repo.clone(),
        results.clone(),
        Arc::new(Timeline),
        Arc::new(GenerationsConfig::default()),
        Arc::new(vec![Box::new(SingleSuccessProvider {
            calls: Mutex::new(0),
        })]),
        Arc::new(UnconfiguredGenerationAssetPort),
        Arc::new(NoUsage),
    )
    .with_delivery_resolver(Arc::new(FixedDeliveryResolver {
        mode: GenerationDeliveryMode::RemoteOnly,
        ttl: Some(3_600),
    }));
    let created = GenerationsService::create_generation(
        &state,
        &owner(None),
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();

    let rows = results.rows.lock().unwrap().clone();
    assert_eq!(rows.len(), 1);
    let media = rows[0]
        .resource_snapshot
        .as_ref()
        .expect("provider media snapshot");
    let expires_at = media.expires_at.clone().expect("provider URL expiry");
    let parsed = chrono::DateTime::parse_from_rfc3339(&expires_at).expect("RFC3339 expiry");
    let delta = parsed.timestamp() - chrono::Utc::now().timestamp();
    assert!(
        (3_500..=3_700).contains(&delta),
        "expiry must be finished_at + vendor TTL, got {delta}s"
    );
    assert!(media.url.is_some(), "the provider URL stays on the result");
    assert!(
        rows[0].drive_node_id.is_none(),
        "nothing was copied to Drive"
    );
    assert!(
        rows[0].asset_id.is_none(),
        "no asset was created automatically"
    );

    let snapshot = repo
        .deliveries
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .expect("persisted delivery snapshot");
    assert_eq!(snapshot.delivery_mode, GenerationDeliveryMode::RemoteOnly);
    assert_eq!(snapshot.delivery_state, GenerationDeliveryState::Skipped);
    assert_eq!(snapshot.remote_url.as_deref(), media.url.as_deref());
    assert!(snapshot.assets_expires_at_epoch_ms.is_some());
}

#[tokio::test]
async fn a_failed_generation_settles_the_delivery_snapshot_instead_of_leaving_it_pending() {
    let repo = Arc::new(Memory::default());
    let results = Arc::new(Results::default());
    let state = GenerationsServiceState::new(
        repo.clone(),
        results.clone(),
        Arc::new(Timeline),
        Arc::new(GenerationsConfig::default()),
        Arc::new(vec![Box::new(ScriptedAttemptProvider {
            calls: Mutex::new(0),
        })]),
        Arc::new(UnconfiguredGenerationAssetPort),
        Arc::new(NoUsage),
    )
    .with_delivery_resolver(Arc::new(FixedDeliveryResolver {
        mode: GenerationDeliveryMode::ToDrive,
        ttl: Some(3_600),
    }));
    let created = GenerationsService::create_generation(
        &state,
        &owner(None),
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    assert_eq!(created.generation.status, GenerationStatus::Failed);
    let snapshot = repo
        .deliveries
        .lock()
        .unwrap()
        .get(&created.generation.id)
        .cloned()
        .expect("delivery snapshot");
    assert_eq!(snapshot.delivery_mode, GenerationDeliveryMode::ToDrive);
    assert_eq!(
        snapshot.delivery_state,
        GenerationDeliveryState::Failed,
        "a failed generation must not leave its delivery pending forever"
    );
}

/// Storage-center policy stub whose resolution always fails.
struct FailingDeliveryResolver;

impl GenerationDeliveryResolver for FailingDeliveryResolver {
    fn resolve<'a>(
        &'a self,
        _request: GenerationDeliveryResolveRequest,
    ) -> GenerationDeliveryFuture<'a, GenerationDeliverySnapshot> {
        Box::pin(async move {
            Err(GenerationsError::Delivery(
                "storage center unavailable".to_string(),
            ))
        })
    }
}

fn state_with_delivery_resolver(
    resolver: Arc<dyn GenerationDeliveryResolver>,
) -> (Arc<Memory>, Arc<Results>, GenerationsServiceState) {
    let repo = Arc::new(Memory::default());
    let results = Arc::new(Results::default());
    let state = GenerationsServiceState::new(
        repo.clone(),
        results.clone(),
        Arc::new(Timeline),
        Arc::new(GenerationsConfig::default()),
        Arc::new(vec![Box::new(SingleSuccessProvider {
            calls: Mutex::new(0),
        })]),
        Arc::new(UnconfiguredGenerationAssetPort),
        Arc::new(NoUsage),
    )
    .with_delivery_resolver(resolver);
    (repo, results, state)
}

#[tokio::test]
async fn delivery_resolve_failure_falls_back_to_remote_only_without_inventing_expiry() {
    let (repo, results, state) = state_with_delivery_resolver(Arc::new(FailingDeliveryResolver));
    let created = GenerationsService::create_generation(
        &state,
        &owner(None),
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();

    let rows = results.rows.lock().unwrap().clone();
    let media = rows[0]
        .resource_snapshot
        .as_ref()
        .expect("provider media snapshot");
    assert!(
        media.expires_at.is_none(),
        "no TTL was reported, so no expiry may be invented"
    );
    assert!(media.url.is_some());

    let snapshot = repo
        .deliveries
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .expect("fallback snapshot is persisted");
    assert_eq!(snapshot.delivery_mode, GenerationDeliveryMode::RemoteOnly);
    assert_eq!(snapshot.delivery_state, GenerationDeliveryState::Skipped);
    assert_eq!(snapshot.remote_url.as_deref(), media.url.as_deref());
    assert!(snapshot.assets_expires_at_epoch_ms.is_none());
    assert_eq!(rows[0].asset_id, None);
}

#[tokio::test]
async fn to_drive_clears_the_provider_url_expiry_once_the_executor_imports_the_result() {
    let (_repo, results, state) = state_with_delivery_resolver(Arc::new(FixedDeliveryResolver {
        mode: GenerationDeliveryMode::ToDrive,
        ttl: Some(3_600),
    }));
    let state = state.with_drive_delivery_port(Arc::new(RecordingDriveDeliveryPort {
        calls: Mutex::new(Vec::new()),
        fail: false,
    }));
    let created = GenerationsService::create_generation(
        &state,
        &owner(None),
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();
    let rows = results.rows.lock().unwrap().clone();
    let media = rows[0]
        .resource_snapshot
        .as_ref()
        .expect("provider media snapshot");
    assert!(
        media.expires_at.is_none(),
        "once the result lives in Drive its provider URL expiry is cleared"
    );
    let snapshot = _repo
        .deliveries
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .expect("delivery snapshot");
    assert_eq!(snapshot.delivery_mode, GenerationDeliveryMode::ToDrive);
    assert_eq!(
        snapshot.delivery_state,
        GenerationDeliveryState::Imported,
        "the wired executor copies the result and settles the delivery"
    );
    assert!(snapshot.assets_expires_at_epoch_ms.is_some());
    assert_eq!(rows[0].drive_node_id.as_deref(), Some("drive-node-0"));
}

#[tokio::test]
async fn retry_success_settles_the_delivery_snapshot_again() {
    let repo = Arc::new(Memory::default());
    let results = Arc::new(Results::default());
    let state = GenerationsServiceState::new(
        repo.clone(),
        results.clone(),
        Arc::new(Timeline),
        Arc::new(GenerationsConfig::default()),
        Arc::new(vec![Box::new(ScriptedAttemptProvider {
            calls: Mutex::new(0),
        })]),
        Arc::new(UnconfiguredGenerationAssetPort),
        Arc::new(NoUsage),
    )
    .with_delivery_resolver(Arc::new(FixedDeliveryResolver {
        mode: GenerationDeliveryMode::ToDrive,
        ttl: Some(3_600),
    }))
    .with_drive_delivery_port(Arc::new(RecordingDriveDeliveryPort {
        calls: Mutex::new(Vec::new()),
        fail: false,
    }));
    let context = owner(None);
    let created = GenerationsService::create_generation(
        &state,
        &context,
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();
    assert_eq!(created.generation.status, GenerationStatus::Failed);
    let failed_snapshot = repo
        .deliveries
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .expect("failed delivery snapshot");
    assert_eq!(
        failed_snapshot.delivery_state,
        GenerationDeliveryState::Failed
    );
    assert!(failed_snapshot.remote_url.is_none());

    let retried = GenerationsService::retry_generation(&state, &context, &id, Some("transient"))
        .await
        .unwrap();
    assert_eq!(retried.status, GenerationStatus::Succeeded);
    let snapshot = repo
        .deliveries
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .expect("retried delivery snapshot");
    assert_eq!(snapshot.delivery_mode, GenerationDeliveryMode::ToDrive);
    assert_eq!(snapshot.delivery_state, GenerationDeliveryState::Imported);
    assert!(snapshot.assets_expires_at_epoch_ms.is_some());
    assert!(snapshot.remote_url.is_some());

    let rows = results.rows.lock().unwrap().clone();
    assert_eq!(rows.len(), 1);
    let media = rows[0]
        .resource_snapshot
        .as_ref()
        .expect("retried media snapshot");
    assert_eq!(
        media.url.as_deref(),
        Some("https://vendor.example/result.png")
    );
    assert_eq!(rows[0].drive_node_id.as_deref(), Some("drive-node-0"));
    assert!(
        media.expires_at.is_none(),
        "the imported retry result drops the provider URL expiry"
    );
}

/// Drive delivery stub: copies results by stamping synthetic Drive identities.
struct RecordingDriveDeliveryPort {
    calls: Mutex<Vec<(String, usize)>>,
    fail: bool,
}

impl GenerationDriveDeliveryPort for RecordingDriveDeliveryPort {
    fn deliver<'a>(
        &'a self,
        snapshot: &'a GenerationDeliverySnapshot,
        results: &'a [GenerationResult],
        _context: &'a GenerationsRequestContext,
    ) -> GenerationDeliveryFuture<'a, GenerationDriveDeliveryOutcome> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push((snapshot.generation_id.clone(), results.len()));
            if self.fail {
                return Err(GenerationsError::Delivery(
                    "drive uploader unavailable".to_string(),
                ));
            }
            let imported_count = results.len();
            let mut updated = results.to_vec();
            for (index, result) in updated.iter_mut().enumerate() {
                result.drive_space_id = Some("space-1".to_string());
                result.drive_node_id = Some(format!("drive-node-{index}"));
                result.drive_uri = Some(format!("drive://spaces/space-1/nodes/drive-node-{index}"));
            }
            Ok(GenerationDriveDeliveryOutcome {
                results: updated,
                imported_count,
                failed_count: 0,
            })
        })
    }
}

fn state_with_drive_delivery(
    mode: GenerationDeliveryMode,
    port: Arc<RecordingDriveDeliveryPort>,
) -> (Arc<Memory>, Arc<Results>, GenerationsServiceState) {
    let repo = Arc::new(Memory::default());
    let results = Arc::new(Results::default());
    let state = GenerationsServiceState::new(
        repo.clone(),
        results.clone(),
        Arc::new(Timeline),
        Arc::new(GenerationsConfig::default()),
        Arc::new(vec![Box::new(SingleSuccessProvider {
            calls: Mutex::new(0),
        })]),
        Arc::new(UnconfiguredGenerationAssetPort),
        Arc::new(NoUsage),
    )
    .with_delivery_resolver(Arc::new(FixedDeliveryResolver {
        mode,
        ttl: Some(3_600),
    }))
    .with_drive_delivery_port(port);
    (repo, results, state)
}

#[tokio::test]
async fn a_to_drive_generation_is_copied_into_drive_and_records_the_file_id() {
    let port = Arc::new(RecordingDriveDeliveryPort {
        calls: Mutex::new(Vec::new()),
        fail: false,
    });
    let (repo, results, state) =
        state_with_drive_delivery(GenerationDeliveryMode::ToDrive, port.clone());
    let created = GenerationsService::create_generation(
        &state,
        &owner(None),
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();
    assert_eq!(
        port.calls.lock().unwrap().clone(),
        vec![(id.clone(), 1usize)],
        "the executor is called exactly once for the to_drive generation"
    );

    let rows = results.rows.lock().unwrap().clone();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].drive_node_id.as_deref(), Some("drive-node-0"));
    assert_eq!(rows[0].drive_space_id.as_deref(), Some("space-1"));
    assert_eq!(
        rows[0].drive_uri.as_deref(),
        Some("drive://spaces/space-1/nodes/drive-node-0")
    );
    assert!(
        rows[0].asset_id.is_none(),
        "auto-save is disabled by default; the Drive copy is still recorded"
    );
    assert!(
        rows[0]
            .resource_snapshot
            .as_ref()
            .expect("media snapshot")
            .expires_at
            .is_none(),
        "a result that lives in Drive no longer carries the provider URL expiry"
    );

    let snapshot = repo
        .deliveries
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .expect("delivery snapshot");
    assert_eq!(snapshot.delivery_state, GenerationDeliveryState::Imported);
    assert!(snapshot.assets_expires_at_epoch_ms.is_some());
}

#[tokio::test]
async fn a_remote_only_generation_never_invokes_the_drive_executor() {
    let port = Arc::new(RecordingDriveDeliveryPort {
        calls: Mutex::new(Vec::new()),
        fail: false,
    });
    let (repo, results, state) =
        state_with_drive_delivery(GenerationDeliveryMode::RemoteOnly, port.clone());
    let created = GenerationsService::create_generation(
        &state,
        &owner(None),
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();
    assert!(
        port.calls.lock().unwrap().is_empty(),
        "remote_only must never copy media into Drive"
    );
    let rows = results.rows.lock().unwrap().clone();
    assert!(rows[0].drive_node_id.is_none());
    assert!(
        rows[0]
            .resource_snapshot
            .as_ref()
            .expect("media snapshot")
            .expires_at
            .is_some(),
        "remote_only results keep the provider URL expiry"
    );
    let snapshot = repo.deliveries.lock().unwrap().get(&id).cloned().unwrap();
    assert_eq!(snapshot.delivery_state, GenerationDeliveryState::Skipped);
}

#[tokio::test]
async fn a_failed_drive_copy_keeps_the_provider_url_and_marks_the_delivery_failed() {
    let port = Arc::new(RecordingDriveDeliveryPort {
        calls: Mutex::new(Vec::new()),
        fail: true,
    });
    let (repo, results, state) =
        state_with_drive_delivery(GenerationDeliveryMode::ToDrive, port.clone());
    let created = GenerationsService::create_generation(
        &state,
        &owner(None),
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();
    assert_eq!(port.calls.lock().unwrap().len(), 1);
    let rows = results.rows.lock().unwrap().clone();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].drive_node_id.is_none());
    assert!(
        rows[0]
            .resource_snapshot
            .as_ref()
            .expect("media snapshot")
            .expires_at
            .is_some(),
        "a failed Drive copy keeps the provider URL and its expiry"
    );
    assert_eq!(
        rows[0]
            .resource_snapshot
            .as_ref()
            .and_then(|media| media.url.as_deref()),
        Some("https://vendor.example/result.png")
    );
    let snapshot = repo.deliveries.lock().unwrap().get(&id).cloned().unwrap();
    assert_eq!(snapshot.delivery_state, GenerationDeliveryState::Failed);
}

#[tokio::test]
async fn the_storage_preference_defaults_off_and_can_be_switched_on_and_off() {
    let (_repo, _results, state) = state_with_delivery_resolver(Arc::new(FixedDeliveryResolver {
        mode: GenerationDeliveryMode::RemoteOnly,
        ttl: None,
    }));
    let context = owner(None);
    let initial = GenerationsService::get_storage_preference(&state, &context)
        .await
        .unwrap();
    assert!(!initial.auto_save_to_drive, "auto-save starts switched off");

    let enabled = GenerationsService::set_storage_preference(
        &state,
        &context,
        &SetStoragePreferenceRequest {
            auto_save_to_drive: true,
        },
    )
    .await
    .unwrap();
    assert!(enabled.auto_save_to_drive);
    assert!(
        GenerationsService::get_storage_preference(&state, &context)
            .await
            .unwrap()
            .auto_save_to_drive
    );

    let disabled = GenerationsService::set_storage_preference(
        &state,
        &context,
        &SetStoragePreferenceRequest {
            auto_save_to_drive: false,
        },
    )
    .await
    .unwrap();
    assert!(!disabled.auto_save_to_drive);
    assert!(
        !GenerationsService::get_storage_preference(&state, &context)
            .await
            .unwrap()
            .auto_save_to_drive
    );
}

#[tokio::test]
async fn a_user_who_switched_auto_save_off_keeps_a_to_drive_policy_remote_only() {
    let port = Arc::new(RecordingDriveDeliveryPort {
        calls: Mutex::new(Vec::new()),
        fail: false,
    });
    let (repo, results, state) =
        state_with_drive_delivery(GenerationDeliveryMode::ToDrive, port.clone());
    let context = owner(None);
    GenerationsService::set_storage_preference(
        &state,
        &context,
        &SetStoragePreferenceRequest {
            auto_save_to_drive: false,
        },
    )
    .await
    .unwrap();
    let created = GenerationsService::create_generation(
        &state,
        &context,
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();
    assert!(
        port.calls.lock().unwrap().is_empty(),
        "an explicit opt-out keeps generated media remote"
    );
    let snapshot = repo.deliveries.lock().unwrap().get(&id).cloned().unwrap();
    assert_eq!(snapshot.delivery_mode, GenerationDeliveryMode::RemoteOnly);
    assert_eq!(snapshot.delivery_state, GenerationDeliveryState::Skipped);
    let rows = results.rows.lock().unwrap().clone();
    assert!(rows[0].drive_node_id.is_none());
    assert_eq!(rows[0].asset_id, None);
    assert!(rows[0]
        .resource_snapshot
        .as_ref()
        .expect("media snapshot")
        .expires_at
        .is_some());
}

#[tokio::test]
async fn a_user_who_switched_auto_save_on_follows_the_to_drive_policy() {
    let port = Arc::new(RecordingDriveDeliveryPort {
        calls: Mutex::new(Vec::new()),
        fail: false,
    });
    let (repo, results, state) =
        state_with_drive_delivery(GenerationDeliveryMode::ToDrive, port.clone());
    let context = owner(None);
    GenerationsService::set_storage_preference(
        &state,
        &context,
        &SetStoragePreferenceRequest {
            auto_save_to_drive: true,
        },
    )
    .await
    .unwrap();
    let created = GenerationsService::create_generation(
        &state,
        &context,
        GenerationModality::Image,
        "text_to_image",
        &request(),
    )
    .await
    .unwrap();
    let id = created.generation.id.clone();
    assert_eq!(port.calls.lock().unwrap().len(), 1);
    let snapshot = repo.deliveries.lock().unwrap().get(&id).cloned().unwrap();
    assert_eq!(snapshot.delivery_mode, GenerationDeliveryMode::ToDrive);
    assert_eq!(snapshot.delivery_state, GenerationDeliveryState::Imported);
    let rows = results.rows.lock().unwrap().clone();
    assert_eq!(rows[0].drive_node_id.as_deref(), Some("drive-node-0"));
}
