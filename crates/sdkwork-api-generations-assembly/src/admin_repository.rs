//! PostgreSQL reads for the backend-operations API: dispatch jobs, provider
//! source-event inbox rows, and reconciliation run registration.

use async_trait::async_trait;
use sdkwork_intelligence_generations_service::domain::admin::{
    CreateReconciliationRunRequest, GenerationDispatchJob, GenerationSourceEvent, ReconciliationRun,
};
use sdkwork_intelligence_generations_service::error::GenerationsError;
use sdkwork_intelligence_generations_service::ports::{
    GenerationAdminRepository, ListDispatchJobsParams, ListSourceEventsParams,
};
use sqlx::PgPool;

pub struct PostgresGenerationAdminRepository {
    pool: PgPool,
}

impl PostgresGenerationAdminRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn rfc3339_timestamp(value: sqlx::types::time::OffsetDateTime) -> String {
    chrono::DateTime::from_timestamp(value.unix_timestamp(), value.nanosecond() % 1_000_000_000)
        .map(|datetime| datetime.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| value.to_string())
}

fn encode_cursor(timestamp: sqlx::types::time::OffsetDateTime, id: &str) -> String {
    format!(
        "{}|{}",
        timestamp
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
        id
    )
}

fn decode_cursor(cursor: &str) -> Option<(time::OffsetDateTime, String)> {
    let (created_at, id) = cursor.split_once('|')?;
    let created_at =
        time::OffsetDateTime::parse(created_at, &time::format_description::well_known::Rfc3339)
            .ok()?;
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    Some((created_at, id.to_string()))
}

#[derive(sqlx::FromRow)]
struct DispatchJobRow {
    id: String,
    generation_id: String,
    source_provider: String,
    operation_type: String,
    status: String,
    attempt_count: i32,
    lease_owner: Option<String>,
    lease_expires_at: Option<sqlx::types::time::OffsetDateTime>,
    next_attempt_at: Option<sqlx::types::time::OffsetDateTime>,
    created_at: sqlx::types::time::OffsetDateTime,
    updated_at: sqlx::types::time::OffsetDateTime,
}

impl DispatchJobRow {
    fn into_view(self) -> GenerationDispatchJob {
        GenerationDispatchJob {
            id: self.id,
            generation_id: self.generation_id,
            source_provider: self.source_provider,
            operation_type: self.operation_type,
            status: self.status,
            attempt_count: self.attempt_count,
            lease_owner: self.lease_owner,
            lease_expires_at: self.lease_expires_at.map(rfc3339_timestamp),
            next_attempt_at: self.next_attempt_at.map(rfc3339_timestamp),
            created_at: rfc3339_timestamp(self.created_at),
            updated_at: rfc3339_timestamp(self.updated_at),
        }
    }
}

#[derive(sqlx::FromRow)]
struct SourceEventRow {
    id: String,
    source_provider: String,
    source_event_id: String,
    status: String,
    received_at: sqlx::types::time::OffsetDateTime,
}

impl SourceEventRow {
    fn into_view(self) -> GenerationSourceEvent {
        GenerationSourceEvent {
            id: self.id,
            source_provider: self.source_provider,
            source_event_id: self.source_event_id,
            status: self.status,
            received_at: rfc3339_timestamp(self.received_at),
        }
    }
}

#[async_trait]
impl GenerationAdminRepository for PostgresGenerationAdminRepository {
    async fn list_dispatch_jobs(
        &self,
        params: ListDispatchJobsParams,
    ) -> Result<(Vec<GenerationDispatchJob>, Option<String>, bool), GenerationsError> {
        let page_size = i64::from(params.page_size.unwrap_or(20).clamp(1, 200));
        let cursor = params.cursor.as_deref().and_then(decode_cursor);
        if params.cursor.as_deref().is_some_and(|value| !value.trim().is_empty()) && cursor.is_none() {
            return Err(GenerationsError::InvalidInput(
                "cursor is not a valid dispatch-job cursor".to_string(),
            ));
        }
        let mut sql = String::from(
            "SELECT id, generation_id, source_provider, operation_type, status, attempt_count, lease_owner, lease_expires_at, next_attempt_at, created_at, updated_at FROM generation_dispatch_job WHERE 1 = 1",
        );
        let mut placeholder = 1usize;
        if params.status.is_some() {
            sql.push_str(&format!(" AND status = ${placeholder}"));
            placeholder += 1;
        }
        if params.lease_owner.is_some() {
            sql.push_str(&format!(" AND lease_owner = ${placeholder}"));
            placeholder += 1;
        }
        if cursor.is_some() {
            sql.push_str(&format!(
                " AND (created_at, id) < (${placeholder}::timestamptz, ${next})",
                next = placeholder + 1
            ));
            placeholder += 2;
        }
        sql.push_str(&format!(
            " ORDER BY created_at DESC, id DESC LIMIT ${placeholder}"
        ));

        let mut query = sqlx::query_as::<_, DispatchJobRow>(sqlx::AssertSqlSafe(sql));
        if let Some(status) = params.status.as_deref() {
            query = query.bind(status);
        }
        if let Some(lease_owner) = params.lease_owner.as_deref() {
            query = query.bind(lease_owner);
        }
        if let Some((created_at, _)) = cursor.as_ref() {
            query = query.bind(created_at);
        }
        if let Some((_, id)) = cursor.as_ref() {
            query = query.bind(id);
        }
        query = query.bind(page_size + 1);
        let rows = query.fetch_all(&self.pool).await?;
        let limit = page_size as usize;
        let has_more = rows.len() > limit;
        let rows: Vec<DispatchJobRow> = rows.into_iter().take(limit).collect();
        let next_cursor = if has_more {
            rows.last().map(|row| encode_cursor(row.created_at, &row.id))
        } else {
            None
        };
        Ok((rows.into_iter().map(DispatchJobRow::into_view).collect(), next_cursor, has_more))
    }

    async fn get_dispatch_job(
        &self,
        id: &str,
    ) -> Result<Option<GenerationDispatchJob>, GenerationsError> {
        let row = sqlx::query_as::<_, DispatchJobRow>(
            "SELECT id, generation_id, source_provider, operation_type, status, attempt_count, lease_owner, lease_expires_at, next_attempt_at, created_at, updated_at FROM generation_dispatch_job WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(DispatchJobRow::into_view))
    }

    async fn list_source_events(
        &self,
        params: ListSourceEventsParams,
    ) -> Result<(Vec<GenerationSourceEvent>, Option<String>, bool), GenerationsError> {
        let page_size = i64::from(params.page_size.unwrap_or(50).clamp(1, 200));
        let cursor = params.cursor.as_deref().and_then(decode_cursor);
        if params.cursor.as_deref().is_some_and(|value| !value.trim().is_empty()) && cursor.is_none() {
            return Err(GenerationsError::InvalidInput(
                "cursor is not a valid source-event cursor".to_string(),
            ));
        }
        let mut sql = String::from(
            "SELECT id, source_provider, source_event_id, status, received_at FROM generation_source_inbox_event WHERE 1 = 1",
        );
        let mut placeholder = 1usize;
        if params.source_provider.is_some() {
            sql.push_str(&format!(" AND source_provider = ${placeholder}"));
            placeholder += 1;
        }
        if params.status.is_some() {
            sql.push_str(&format!(" AND status = ${placeholder}"));
            placeholder += 1;
        }
        if cursor.is_some() {
            sql.push_str(&format!(
                " AND (received_at, id) < (${placeholder}::timestamptz, ${next})",
                next = placeholder + 1
            ));
            placeholder += 2;
        }
        sql.push_str(&format!(
            " ORDER BY received_at DESC, id DESC LIMIT ${placeholder}"
        ));

        let mut query = sqlx::query_as::<_, SourceEventRow>(sqlx::AssertSqlSafe(sql));
        if let Some(source_provider) = params.source_provider.as_deref() {
            query = query.bind(source_provider);
        }
        if let Some(status) = params.status.as_deref() {
            query = query.bind(status);
        }
        if let Some((received_at, _)) = cursor.as_ref() {
            query = query.bind(received_at);
        }
        if let Some((_, id)) = cursor.as_ref() {
            query = query.bind(id);
        }
        query = query.bind(page_size + 1);
        let rows = query.fetch_all(&self.pool).await?;
        let limit = page_size as usize;
        let has_more = rows.len() > limit;
        let rows: Vec<SourceEventRow> = rows.into_iter().take(limit).collect();
        let next_cursor = if has_more {
            rows.last().map(|row| encode_cursor(row.received_at, &row.id))
        } else {
            None
        };
        Ok((rows.into_iter().map(SourceEventRow::into_view).collect(), next_cursor, has_more))
    }

    async fn create_reconciliation_run(
        &self,
        request: &CreateReconciliationRunRequest,
    ) -> Result<ReconciliationRun, GenerationsError> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut tx = self.pool.begin().await?;
        let created_at: sqlx::types::time::OffsetDateTime = sqlx::query_scalar(
            "INSERT INTO generation_reconciliation_run (id, tenant_id, source_provider, operator_id, dry_run, status) VALUES ($1, $2, $3, $4, $5, 'accepted') RETURNING created_at",
        )
        .bind(&id)
        .bind(&request.tenant_id)
        .bind(request.source_provider.as_deref())
        .bind(&request.operator_id)
        .bind(request.dry_run.unwrap_or(false))
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(ReconciliationRun {
            id,
            tenant_id: request.tenant_id.clone(),
            source_provider: request.source_provider.clone(),
            status: "accepted".to_string(),
            created_at: rfc3339_timestamp(created_at),
        })
    }
}
